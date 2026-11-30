//! A post that asks an agent for work (`posting.post`, action `ask-participant`) on the one writer:
//! the Turn, its Topic filings, `turn-said`, what each addressed Participant now owes (`owe`), the
//! coordination it grants and the author's operation key, in one transaction. The caller hands each
//! recorded request to native dispatch only after it commits; nothing is dispatched from here.
//!
//! **Owned shape** (everything else is forwarded, nothing written): new work. Plain text parts; one
//! or more dispatch specs naming a current Participant, each with an optional named runtime, model,
//! effort, Persona (or `none`) and `coordinate`; `addressed_to`, `topics` of this Conversation,
//! `because` and `op`. No reply (a reply may continue work), no governed material, follow-up,
//! consent, execution mode, repository, reach, artifact or reference parts.
//!
//! **Authority and facts are read from the record inside the job.** The only outside fact is the
//! MARS catalogue, asked for only when a Participant's declared default runtime must be judged
//! (`runtime_judge`): the first pass writes nothing and says so, and the second is given it.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use mentis_record::pyjson::{self, Py, dict};
use mentis_record::write::opkeys;
use mentis_record::write::{ActRecord, EntryRecord, Txn, WriteError, Writer};
use mentis_record::{Flow, Param};
use serde_json::{Map, Value as Json};

use crate::artifacts::{R, Rec, Stop, fwd, standings, text_col};
use crate::mars::{NodeOffer, admission, auth, model, quota, selection};
use crate::turns::{CONTRIBUTION, IN_CONVERSATION, definition, links_from, owner};

pub const ACTION: &str = "ask-participant";
const UNATTRIBUTED: &str = "unattributed-local-request";
const KEYED: &str = "operation-keyed";
const ABOUT_TOPIC: &str = "about-topic";
const TOPIC_OF: &str = "topic-of";
const DESIGNATED_AS: &str = "designated-as";
const NO_PERSONA: &str = "none";
/// `worker.AUTHORITY`: the organising operations and `coordinate`.
const AUTHORITY: [&str; 7] = [
    "coordinate",
    "open_conversation",
    "open_topic",
    "propose_material",
    "respond",
    "summon_participant",
    "write_source",
];

const PRIOR_KEY: &str = "SELECT id, detail FROM operational INDEXED BY idx_operational_actor \
    WHERE actor = ?1 AND act = 'operation-keyed' AND json_extract(detail, '$.op') = ?2 ORDER BY seq";
const CONVERSATION_ENTRY: &str = "SELECT 1 FROM entry WHERE id = ?1 AND family = 'entry' \
    AND def_name = 'conversation' AND link_relation IS NULL LIMIT 1";
const LATER_VERSION: &str = "SELECT 1 FROM entry WHERE link_from = ?1 \
    AND link_relation = 'supersedes' LIMIT 1";
const PARTICIPANT: &str = "SELECT 1 FROM entry e WHERE e.id = ?1 AND e.family = 'entry' \
    AND e.def_name = 'participant' AND e.link_relation IS NULL AND NOT EXISTS (SELECT 1 FROM entry s \
    WHERE s.link_from = e.id AND s.link_relation = 'supersedes') LIMIT 1";
/// `association(cv, conversation)`: every Magnet a claim or an owner route names here.
const CLAIMED: &str = "SELECT json_extract(detail, '$.magnet') FROM operational \
    INDEXED BY idx_operational_conversation \
    WHERE conversation = ?1 AND act = 'own-conversation-claimed' \
    AND json_extract(detail, '$.magnet') IS NOT NULL";
const ROUTED: &str = "SELECT json_extract(detail, '$.own[1]') FROM operational \
    INDEXED BY idx_operational_conversation \
    WHERE conversation = ?1 AND act = 'agent-request-routed' \
    AND json_extract(detail, '$.own[0]') = 'magnet'";
const INTAKE_LINKS: &str = "SELECT id, link_from, link_to FROM entry \
    WHERE def_name = 'carries-intake' AND link_relation = 'carries-intake' ORDER BY seq";
const NUMBER: &str = "WITH members AS (SELECT DISTINCT e.id, e.recorded_at, e.seq FROM entry h \
    JOIN entry e ON e.id = h.link_from WHERE h.link_to = ?1 AND h.link_relation = 'in-conversation' \
    AND e.family = 'entry' AND e.def_name = 'contribution' AND e.link_relation IS NULL), \
    numbered AS (SELECT id, ROW_NUMBER() OVER (ORDER BY recorded_at, seq) AS n FROM members) \
    SELECT n FROM numbered WHERE id = ?2";
/// Every newest live `scoped-to` placement of one entry (`placement_delivery`).
const PLACEMENTS: &str = "SELECT id, link_to, body, recorded_at FROM entry \
    WHERE link_from = ?1 AND link_relation = 'scoped-to' ORDER BY seq";
const WHOLE_BRAIN: &str = "SELECT id FROM entry WHERE family = 'entry' \
    AND def_name = 'whole-brain' ORDER BY seq";
/// Every read this module runs itself, registered with the door's EXPLAIN-plan guard. The rest are
/// `artifacts`', `turns`', `mentis-rules`' and the native dispatch reads.
pub const STATEMENTS: [&str; 10] = [
    PRIOR_KEY,
    CONVERSATION_ENTRY,
    LATER_VERSION,
    PARTICIPANT,
    CLAIMED,
    ROUTED,
    INTAKE_LINKS,
    NUMBER,
    PLACEMENTS,
    WHOLE_BRAIN,
];

/// One addressee marked for work.
#[derive(Clone, Debug)]
pub struct Spec {
    participant: String,
    runtime: Option<String>,
    /// The execution node the author named: that node or a refusal, never another.
    node: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    persona: Option<String>,
    coordinate: bool,
}

/// The request as the author sent it, in the one shape this module owns.
#[derive(Clone, Debug)]
pub struct Asked {
    pub conversation: String,
    author: String,
    parts: Vec<Py>,
    addressed_to: Vec<Py>,
    topics: Vec<String>,
    because: Option<String>,
    specs: Vec<Spec>,
    op: Option<String>,
    /// What the operation key's digest covers (`keyed_request`).
    request: Py,
}

/// What one call came to.
#[derive(Clone, Debug)]
pub struct Posted {
    /// `posting.post`'s own answer (a replay carries `replayed`).
    pub operation: Py,
    /// The requests recorded now, each to be handed to dispatch once. Empty on a replay.
    pub dispatch: Vec<String>,
    /// The Conversation's current name.
    pub home_name: String,
}

#[derive(Clone, Debug)]
pub enum Decision {
    Posted(Box<Posted>),
    /// Python's refusal, status and body; nothing written.
    Refused { status: u16, body: Py },
    /// A declared default runtime must be judged: nothing written; run again with the offers.
    NeedsOffers,
    /// Not a case this owns: nothing written.
    Forward(&'static str),
}

/// What the job needs from outside the record.
pub struct World<'a> {
    pub root: &'a Path,
    pub now: f64,
    pub new_id: &'a mut dyn FnMut(&str) -> String,
    /// The execution nodes' catalogues, when the first pass asked for them.
    pub offers: Option<&'a [NodeOffer]>,
}

/// Whether this body names the agent-addressed action at all.
pub fn addresses_an_agent(body: &Json) -> bool {
    body.get("action").and_then(Json::as_str) == Some(ACTION)
}

fn json_py(value: &Json) -> Option<Py> {
    pyjson::loads(&value.to_string())
}

/// `None` or text: `Err` for anything else.
fn optional_text(object: &Map<String, Json>, key: &str) -> Result<Option<String>, ()> {
    match object.get(key) {
        None | Some(Json::Null) => Ok(None),
        Some(Json::String(value)) => Ok(Some(value.clone())),
        _ => Err(()),
    }
}

fn non_empty(object: &Map<String, Json>, key: &str) -> Result<Option<String>, ()> {
    match optional_text(object, key)? {
        Some(value) if value.is_empty() || value.trim() != value => Err(()),
        value => Ok(value),
    }
}

fn optional_bool(object: &Map<String, Json>, key: &str) -> Result<bool, ()> {
    match object.get(key) {
        None | Some(Json::Null) => Ok(false),
        Some(Json::Bool(value)) => Ok(*value),
        _ => Err(()),
    }
}

fn spec(value: &Json) -> Option<Spec> {
    const ALLOWED: [&str; 8] = [
        "participant",
        "node",
        "runtime",
        "model",
        "effort",
        "persona",
        "new_instance",
        "coordinate",
    ];
    let object = value.as_object()?;
    if object.keys().any(|key| !ALLOWED.contains(&key.as_str())) {
        return None;
    }
    // `new_instance` is told to the hand-off only; it records nothing.
    optional_bool(object, "new_instance").ok()?;
    let persona = optional_text(object, "persona")
        .ok()?
        .map(|persona| persona.trim().to_owned())
        .filter(|persona| !persona.is_empty());
    Some(Spec {
        participant: non_empty(object, "participant").ok()??,
        runtime: non_empty(object, "runtime").ok()?,
        node: non_empty(object, "node").ok()?,
        model: non_empty(object, "model").ok()?,
        effort: non_empty(object, "effort").ok()?,
        persona,
        coordinate: optional_bool(object, "coordinate").ok()?,
    })
}

fn strings(value: Option<&Json>) -> Option<Vec<String>> {
    match value {
        None => Some(Vec::new()),
        Some(Json::Array(items)) => items
            .iter()
            .map(|item| item.as_str().filter(|s| !s.is_empty()).map(str::to_owned))
            .collect(),
        _ => None,
    }
}

/// The body of a post, when it is the shape this module owns.
pub fn asked(body: &Json) -> Option<Asked> {
    const ALLOWED: [&str; 11] = [
        "conversation",
        "author",
        "text",
        "parts",
        "addressed_to",
        "topics",
        "because",
        "action",
        "dispatch",
        "op",
        "replies_to",
    ];
    let object = body.as_object()?;
    if !addresses_an_agent(body)
        || object.keys().any(|key| !ALLOWED.contains(&key.as_str()))
        || !matches!(object.get("replies_to"), None | Some(Json::Null))
    {
        return None;
    }
    let conversation = non_empty(object, "conversation").ok()??;
    let author = non_empty(object, "author").ok()??;
    let parts = match object.get("parts") {
        None | Some(Json::Null) => Vec::new(),
        Some(Json::Array(parts)) => parts.clone(),
        _ => return None,
    };
    let parts = if parts.is_empty() {
        let text = match object.get("text") {
            None => "",
            Some(Json::String(text)) => text,
            _ => return None,
        };
        vec![dict([("type", Py::str("text")), ("text", Py::str(text))])]
    } else {
        parts
            .iter()
            .map(|part| {
                let part = part.as_object()?;
                (part.len() == 2 && part.get("type")?.as_str()? == "text").then_some(())?;
                Some(dict([
                    ("type", Py::str("text")),
                    ("text", Py::str(part.get("text")?.as_str()?)),
                ]))
            })
            .collect::<Option<Vec<_>>>()?
    };
    // Work with no words is refused at admission; Python's words for it are its own.
    if parts
        .iter()
        .all(|part| part.get("text").and_then(Py::as_str).is_none_or(|t| t.trim().is_empty()))
    {
        return None;
    }
    let specs = object
        .get("dispatch")?
        .as_array()?
        .iter()
        .map(spec)
        .collect::<Option<Vec<_>>>()?;
    if specs.is_empty() {
        return None;
    }
    let op = match object.get("op") {
        None | Some(Json::Null) => None,
        Some(Json::String(op)) if !op.trim().is_empty() && op.chars().count() <= 200 => {
            Some(op.clone())
        }
        _ => return None,
    };
    let mut keyed = Map::new();
    keyed.insert("route".into(), Json::String("turn".into()));
    keyed.insert("conversation".into(), Json::String(conversation.clone()));
    for key in [
        "parts",
        "text",
        "replies_to",
        "addressed_to",
        "action",
        "dispatch",
        "chose",
        "topics",
        "because",
        "requires",
        "ask_mentis",
        "governed",
    ] {
        keyed.insert(key.into(), object.get(key).cloned().unwrap_or(Json::Null));
    }
    Some(Asked {
        addressed_to: strings(object.get("addressed_to"))?
            .into_iter()
            .map(Py::Str)
            .collect(),
        topics: strings(object.get("topics"))?,
        because: optional_text(object, "because").ok()?,
        conversation,
        author,
        parts,
        specs,
        op,
        request: json_py(&Json::Object(keyed))?,
    })
}

// -- the record ----------------------------------------------------------------------------------

fn found(rec: &mut Rec<'_, '_>, sql: &'static str, params: &[Param<'_>]) -> R<bool> {
    let mut any = false;
    rec.tx.query(sql, params, &mut |_| {
        any = true;
        Ok(Flow::Stop)
    })?;
    Ok(any)
}

fn stands(rec: &mut Rec<'_, '_>, id: &str) -> R<bool> {
    Ok(standings(rec, &[id.to_owned()])?.get(id).is_some_and(|s| s.0))
}

/// The one Magnet this Conversation is claimed by, `Ok(None)` for none.
fn magnet_of(rec: &mut Rec<'_, '_>, conversation: &str) -> R<Option<String>> {
    let mut magnets = BTreeSet::new();
    let mut odd = false;
    for sql in [CLAIMED, ROUTED] {
        rec.tx.query(sql, &[Param::Text(conversation)], &mut |row| {
            match text_col(row, 0)? {
                Some(magnet) if !magnet.is_empty() => {
                    magnets.insert(magnet);
                }
                _ => odd = true,
            }
            Ok(Flow::Continue)
        })?;
    }
    if odd || magnets.len() > 1 {
        return fwd("Magnet claims Python words");
    }
    Ok(magnets.into_iter().next())
}

/// `intake_carrier()`: the one standing designation whose Persona stands, as (participant, persona).
fn intake_carrier(rec: &mut Rec<'_, '_>) -> R<Option<(String, String)>> {
    let mut links = Vec::new();
    rec.tx.query(INTAKE_LINKS, &[], &mut |row| {
        links.push((
            text_col(row, 0)?.unwrap_or_default(),
            text_col(row, 1)?.unwrap_or_default(),
            text_col(row, 2)?.unwrap_or_default(),
        ));
        Ok(Flow::Continue)
    })?;
    let ids: Vec<String> = links.iter().map(|link| link.0.clone()).collect();
    let standing = standings(rec, &ids)?;
    links.retain(|link| standing.get(&link.0).is_some_and(|s| s.0));
    let [(_, participant, persona)] = links.as_slice() else {
        return Ok(None);
    };
    if !stands(rec, persona)? {
        return Ok(None);
    }
    Ok(Some((participant.clone(), persona.clone())))
}

/// `designated_persona`: the Persona a Participant wears when addressed and nobody chooses one, or
/// why none resolves, as the request records it.
fn designated_persona(rec: &mut Rec<'_, '_>, participant: &str) -> R<Vec<(&'static str, Py)>> {
    let links = links_from(rec, participant, DESIGNATED_AS)?;
    let ids: Vec<String> = links.iter().map(|(id, _)| id.clone()).collect();
    let standing = standings(rec, &ids)?;
    let standing: Vec<&(String, String)> = links
        .iter()
        .filter(|(id, _)| standing.get(id).is_some_and(|s| s.0))
        .collect();
    let unresolved = |why: &str| {
        vec![
            ("persona", Py::None),
            ("persona_from", Py::str("unresolved")),
            ("persona_why", Py::str(why)),
        ]
    };
    let resolved = |persona: &str, source: &str| {
        vec![
            ("persona", Py::str(persona)),
            ("persona_from", Py::str(source)),
        ]
    };
    match standing.as_slice() {
        [_, _, ..] => Ok(unresolved(
            "several designations stand at once; which one applies is a decision only a person can make",
        )),
        [(_, persona)] => {
            if stands(rec, persona)? {
                Ok(resolved(persona, "designation"))
            } else {
                Ok(unresolved(
                    "the designated Persona is not established, or has been superseded, so the designation cannot be honoured as it was made",
                ))
            }
        }
        [] => match intake_carrier(rec)? {
            Some((carrier, persona)) if carrier == participant => Ok(resolved(&persona, "intake")),
            _ => Ok(unresolved("no Persona is designated for this Participant")),
        },
    }
}

/// `addressed_persona`: absent is the designation (the owner's addressing only), `none` is none.
fn addressed_persona(
    rec: &mut Rec<'_, '_>,
    spec: &Spec,
    by_owner: bool,
) -> R<Vec<(&'static str, Py)>> {
    match spec.persona.as_deref() {
        Some(NO_PERSONA) => Ok(vec![
            ("persona", Py::None),
            ("persona_from", Py::str("none-chosen")),
        ]),
        Some(persona) => Ok(vec![
            ("persona", Py::str(persona)),
            ("persona_from", Py::str("chosen")),
        ]),
        None if !by_owner => Ok(Vec::new()),
        None => designated_persona(rec, &spec.participant),
    }
}

/// `_persona_name(cv, persona)`, lowered: whether the work is review is read from it.
fn wears_review(rec: &mut Rec<'_, '_>, persona: Option<&str>) -> R<bool> {
    let Some(persona) = persona else {
        return Ok(false);
    };
    let Some(entry) = rec.entry(persona)? else {
        return Ok(false);
    };
    match entry.body.get("name") {
        None | Some(Py::None) => Ok(false),
        Some(Py::Str(name)) if name.is_ascii() => Ok(name.to_ascii_lowercase().contains("review")),
        _ => fwd("a Persona name Python reads"),
    }
}

/// `routing_inputs` for new work that states no requirements: review is the only thing the
/// structured fields say, and it needs the frontier tier.
fn routing(review: bool) -> Option<Py> {
    review.then(|| {
        dict([
            ("required_tier", Py::str("frontier")),
            ("target_effort", Py::str("high")),
            ("tier_sources", Py::List(vec![Py::str("review")])),
            ("review", Py::Bool(true)),
        ])
    })
}

/// What `resolve_runtime` binds new work to.
struct Binding {
    runtime: Option<String>,
    source: &'static str,
    declaration: Option<String>,
}

// -- what a declared default is judged by ----------------------------------------------------------

/// The delivery the newest live placement of `entry` at any of `at` declares.
fn delivery_at(
    rec: &mut Rec<'_, '_>,
    entry: &str,
    at: &[String],
) -> R<(bool, Option<String>)> {
    let mut rows = Vec::new();
    let mut odd = false;
    rec.tx.query(PLACEMENTS, &[Param::Text(entry)], &mut |row| {
        let at = match row.value(3)? {
            mentis_record::Value::Real(at) => at,
            mentis_record::Value::Integer(at) => at as f64,
            _ => 0.0,
        };
        match text_col(row, 2)?.and_then(|body| pyjson::loads(&body)) {
            Some(body) => rows.push((
                text_col(row, 0)?.unwrap_or_default(),
                text_col(row, 1)?.unwrap_or_default(),
                body,
                at,
            )),
            None => odd = true,
        }
        Ok(Flow::Continue)
    })?;
    if odd {
        return fwd("a placement body this can't read");
    }
    let ids: Vec<String> = rows.iter().map(|row| row.0.clone()).collect();
    let standing = standings(rec, &ids)?;
    rows.retain(|row| !standing.get(&row.0).is_some_and(|s| s.1));
    let placed = !rows.is_empty();
    let newest = rows
        .into_iter()
        .enumerate()
        .filter(|(_, row)| at.contains(&row.1))
        .max_by(|(i, left), (j, right)| left.3.total_cmp(&right.3).then(i.cmp(j)));
    let delivery = newest.and_then(|(_, row)| {
        row.2.get("delivery").map(|level| {
            level.as_str().filter(|l| !l.is_empty()).unwrap_or("full").to_owned()
        })
    });
    Ok((placed, delivery))
}

/// This Kind's fields whose current `form` declares one of `input`.
fn fields_with_input(rec: &mut Rec<'_, '_>, kind: &str, input: &str) -> R<Vec<String>> {
    let Some((_, body)) = definition(rec, kind)? else {
        return Ok(Vec::new());
    };
    Ok(match body.get("form") {
        Some(Py::Dict(fields)) => fields
            .iter()
            .filter(|(_, declared)| {
                declared.get("input").and_then(Py::as_str) == Some(input)
            })
            .map(|(name, _)| name.clone())
            .collect(),
        _ => Vec::new(),
    })
}

/// `requirements_of(delivered_in_full(governing_ids(...)))`: what the governing material this work
/// is given in full requires of a runtime, with what its activities' Disciplines require.
fn material_requirements(
    rec: &mut Rec<'_, '_>,
    conversation: &str,
    persona: Option<&str>,
) -> R<Vec<String>> {
    let governing = admission::governing_components(rec, conversation, persona, &[])?;
    let carried = match persona {
        Some(persona) => admission::placed_at(rec, persona)?,
        None => Vec::new(),
    };
    let mut brain = Vec::new();
    rec.tx.query(WHOLE_BRAIN, &[], &mut |row| {
        brain.push(text_col(row, 0)?.unwrap_or_default());
        Ok(Flow::Continue)
    })?;
    let mut held = Vec::new();
    for item in governing {
        // Only material that directs work: the Persona itself, and anything placed on it that
        // doesn't, are what the work is done as or with, never what governs it.
        if !item.governs || Some(item.id.as_str()) == persona {
            continue;
        }
        if !carried.contains(&item.id) {
            let here = vec![conversation.to_owned()];
            let (placed, local) = delivery_at(rec, &item.id, &here)?;
            let (_, everywhere) = delivery_at(rec, &item.id, &brain)?;
            let levels: Vec<String> = [local, everywhere].into_iter().flatten().collect();
            if placed && !levels.is_empty() && !levels.iter().any(|level| level == "full") {
                continue;
            }
        }
        held.push((item.id, item.kind, item.body));
    }
    let mut named = Vec::new();
    for (_, kind, body) in &held {
        for field in fields_with_input(rec, kind, "activities")? {
            let Some(Py::List(rows)) = body.get(&field) else {
                continue;
            };
            for row in rows {
                if !row.get("key").is_some_and(Py::truthy) {
                    continue;
                }
                let Some(Py::List(disciplines)) = row.get("disciplines") else {
                    continue;
                };
                for discipline in disciplines.iter().filter_map(Py::as_str) {
                    let current = crate::change_workflow::current_entry(rec, discipline)?;
                    if !held.iter().any(|item| item.0 == current)
                        && !named.contains(&current)
                        && stands(rec, &current)?
                    {
                        named.push(current);
                    }
                }
            }
        }
    }
    for id in named {
        if let Some(entry) = rec.entry(&id)? {
            held.push((id, entry.def_name.unwrap_or_default(), entry.body));
        }
    }
    let mut out = Vec::new();
    for (_, kind, body) in &held {
        for field in fields_with_input(rec, kind, "capabilities")? {
            let Some(Py::List(capabilities)) = body.get(&field) else {
                continue;
            };
            for capability in capabilities.iter().filter_map(Py::as_str) {
                if !out.iter().any(|held| held == capability) {
                    out.push(capability.to_owned());
                }
            }
        }
    }
    Ok(out)
}

enum Judged {
    Binds,
    Declines,
    Unasked,
}

/// `runtime_judge`: whether a declared default could take this work now. A judgement that cannot
/// be made (no catalogue answered) is not a refusal: the default stands.
fn judge(
    rec: &mut Rec<'_, '_>,
    world: &World<'_>,
    conversation: &str,
    persona: Option<&str>,
    runtime: &str,
    asked_model: Option<&str>,
    routed: Option<&Py>,
) -> R<Judged> {
    let Some(offers) = world.offers else {
        return Ok(Judged::Unasked);
    };
    if offers.iter().all(|offer| offer.backends_error.is_some()) {
        return Ok(Judged::Binds);
    }
    let need = match routed {
        Some(routed) => Some(admission::model_need(Some(routed))?),
        None => None,
    };
    let request = selection::Request {
        preferred_runtime: Some(runtime.to_owned()),
        requires: material_requirements(rec, conversation, persona)?,
        model: asked_model.map(str::to_owned),
        need,
        standing: model::standing(rec.tx)?,
        holds: quota::read(rec.tx, world.now)?,
        auth_holds: auth::read(rec.tx, world.now)?,
        ..selection::Request::default()
    };
    Ok(match selection::select(offers, &request) {
        Ok(decision) if decision.preferred_used => Judged::Binds,
        _ => Judged::Declines,
    })
}

/// `constraint_of`: what the request records about its runtime, model and effort.
fn constraints(binding: &Binding, spec: &Spec, author: &str, turn: &str) -> Option<Py> {
    if binding.runtime.is_none()
        && spec.model.is_none()
        && spec.effort.is_none()
        && spec.node.is_none()
    {
        return None;
    }
    let mut sources = Vec::new();
    if binding.runtime.is_some() {
        sources.push(("runtime".to_owned(), Py::str(binding.source)));
    }
    if spec.model.is_some() {
        sources.push(("model".to_owned(), Py::str("named")));
    }
    if spec.effort.is_some() {
        sources.push(("effort".to_owned(), Py::str("named")));
    }
    if spec.node.is_some() {
        sources.push(("node".to_owned(), Py::str("named")));
    }
    let bases: Vec<(String, Py)> = sources
        .iter()
        .filter(|(_, source)| source.as_str() == Some("named"))
        .map(|(field, _)| (field.clone(), Py::str(turn)))
        .collect();
    let text = |value: &Option<String>| value.clone().map_or(Py::None, Py::Str);
    let mut out = dict([
        ("runtime", text(&binding.runtime)),
        ("model", text(&spec.model)),
        ("effort", text(&spec.effort)),
        ("requires", Py::List(Vec::new())),
        ("supplied_by", Py::str(author)),
        ("basis", Py::str(turn)),
        ("source", Py::str(binding.source)),
        ("field_sources", Py::Dict(sources)),
        ("constraint_bases", Py::Dict(bases)),
    ]);
    if let Some(declaration) = &binding.declaration {
        out.set("declaration", Py::str(declaration));
    }
    if let Some(node) = &spec.node {
        out.set("node", Py::str(node));
    }
    Some(out)
}

// -- the writes ----------------------------------------------------------------------------------

fn act(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    asked: &Asked,
    turn: &str,
    what: &str,
    because: Option<String>,
    caused_by: Option<&str>,
    about: Vec<Py>,
    detail: Py,
) -> R<String> {
    let id = (world.new_id)("opr");
    rec.tx.append_act(&ActRecord {
        id: id.clone(),
        at: world.now,
        actor: asked.author.clone(),
        act: what.into(),
        conversation: Some(asked.conversation.clone()),
        turn: Some(turn.into()),
        because,
        caused_by: caused_by.map(str::to_owned),
        about: Some(Py::List(about)),
        detail: Some(detail),
        ..ActRecord::default()
    })?;
    Ok(id)
}

#[allow(clippy::too_many_arguments, reason = "the link's own columns")]
fn link(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    from: &str,
    to: &str,
    relation: &str,
    reason: &str,
    author: &str,
    written_by: Option<&str>,
) -> R<()> {
    let Some(version) = rec.relation_version(relation)? else {
        return fwd("a relation the record doesn't define");
    };
    rec.tx.append_entry(&EntryRecord {
        id: (world.new_id)("ent"),
        family: "entry".into(),
        def_name: Some(relation.into()),
        def_version: Some(version),
        body: dict([("reason", Py::str(reason))]),
        attributed_to: author.into(),
        written_by: written_by.map(str::to_owned),
        recorded_at: world.now,
        origin: None,
        link_from: Some(from.into()),
        link_to: Some(to.into()),
        link_relation: Some(relation.into()),
        link_relation_version: Some(version),
    })?;
    Ok(())
}

/// `cv.conversation_name`: the current version's name.
pub(crate) fn home_name(rec: &mut Rec<'_, '_>, conversation: &str) -> R<String> {
    Ok(rec
        .presented_body(conversation)?
        .and_then(|body| body.get("name").and_then(Py::as_str).map(str::to_owned))
        .unwrap_or_default())
}

fn replay(rec: &mut Rec<'_, '_>, asked: &Asked, digest: &str) -> R<Option<Result<Py, Py>>> {
    let Some(op) = asked.op.as_deref() else {
        return Ok(None);
    };
    let mut prior = None;
    let mut odd = false;
    rec.tx.query(
        PRIOR_KEY,
        &[Param::Text(&asked.author), Param::Text(op)],
        &mut |row| {
            match text_col(row, 1)?.and_then(|raw| pyjson::loads(&raw)) {
                Some(detail) => prior = Some((text_col(row, 0)?.unwrap_or_default(), detail)),
                None => odd = true,
            }
            Ok(Flow::Stop)
        },
    )?;
    if odd {
        return fwd("an operation key's record this can't read");
    }
    let Some((first, detail)) = prior else {
        return Ok(None);
    };
    if detail.get("digest").and_then(Py::as_str) != Some(digest) {
        return Ok(Some(Err(dict([
            (
                "error",
                Py::str(
                    "this operation key was already used for a different request; nothing was written. A new occurrence uses a new key",
                ),
            ),
            ("op", Py::str(op)),
            ("first", Py::str(first)),
            ("refused", Py::Bool(true)),
        ]))));
    }
    let Some(mut result @ Py::Dict(_)) = detail.get("result").cloned() else {
        return fwd("an operation key without its result");
    };
    result.set("replayed", Py::Bool(true));
    Ok(Some(Ok(result)))
}

fn owe(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    asked: &Asked,
    spec: &Spec,
    turn: &str,
    by_owner: bool,
) -> R<Result<(String, Py), ()>> {
    let worn = addressed_persona(rec, spec, by_owner)?;
    let persona = worn
        .iter()
        .find(|(key, _)| *key == "persona")
        .and_then(|(_, value)| value.as_str())
        .map(str::to_owned);
    let routed = routing(wears_review(rec, persona.as_deref())?);
    let binding = match &spec.runtime {
        Some(runtime) => Binding {
            runtime: Some(runtime.clone()),
            source: "named",
            declaration: None,
        },
        None => match admission::runtime_default(rec, &spec.participant)? {
            Some(declared) => match declared.runtime {
                Some(runtime) => {
                    match judge(
                        rec,
                        world,
                        &asked.conversation,
                        persona.as_deref(),
                        &runtime,
                        spec.model.as_deref(),
                        routed.as_ref(),
                    )? {
                        Judged::Binds => Binding {
                            runtime: Some(runtime),
                            source: "participant-default",
                            declaration: Some(declared.declaration),
                        },
                        Judged::Declines => Binding {
                            runtime: None,
                            source: "auto",
                            declaration: Some(declared.declaration),
                        },
                        Judged::Unasked => return Ok(Err(())),
                    }
                }
                None => Binding {
                    runtime: None,
                    source: "declared-auto",
                    declaration: Some(declared.declaration),
                },
            },
            None => Binding {
                runtime: None,
                source: "auto",
                declaration: None,
            },
        },
    };
    let mut detail: Vec<(String, Py)> = worn
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect();
    if let Some(constraints) = constraints(&binding, spec, &asked.author, turn) {
        detail.push(("constraints".into(), constraints));
    }
    if let Some(routed) = routed {
        detail.push(("routing".into(), routed));
    }
    detail.push(("expects".into(), Py::str("result")));
    let expectation = act(
        rec,
        world,
        asked,
        turn,
        "expectation-recorded",
        asked.because.clone(),
        None,
        vec![Py::str(&spec.participant)],
        Py::Dict(detail),
    )?;
    let plan = if spec.coordinate {
        let operations = Py::List(AUTHORITY.iter().map(|op| Py::str(*op)).collect());
        let because = "the author granted this work coordination";
        act(
            rec,
            world,
            asked,
            turn,
            "authority-granted",
            Some(because.into()),
            Some(&expectation),
            Vec::new(),
            dict([
                ("operations", operations.clone()),
                ("source", Py::str("explicit")),
                ("origin", Py::None),
            ]),
        )?;
        dict([
            ("continues", Py::None),
            ("operations", operations),
            ("source", Py::str("explicit")),
            ("because", Py::str(because)),
        ])
    } else {
        dict([
            ("continues", Py::None),
            ("operations", Py::None),
            ("source", Py::None),
            ("because", Py::str("no authorised work is being continued")),
        ])
    };
    Ok(Ok((expectation, plan)))
}

fn decide(rec: &mut Rec<'_, '_>, asked: &Asked, world: &mut World<'_>) -> R<Decision> {
    let cid = asked.conversation.as_str();
    if !found(rec, CONVERSATION_ENTRY, &[Param::Text(cid)])? {
        return Ok(Decision::Refused {
            status: 400,
            body: dict([
                (
                    "error",
                    Py::str(format!("{cid} is not a conversation in this record")),
                ),
                ("kind", Py::str("BadRequest")),
                ("conversation", Py::str(cid)),
            ]),
        });
    }
    if found(rec, LATER_VERSION, &[Param::Text(cid)])? {
        return fwd("a later version of a Conversation");
    }
    if magnet_of(rec, cid)?.is_some() {
        return Ok(Decision::Refused {
            status: 422,
            body: dict([
                (
                    "error",
                    Py::str("send managed Magnet messages through /fluid/api/requests"),
                ),
                ("code", Py::str("managed-request-door")),
                ("refused", Py::Bool(true)),
            ]),
        });
    }
    let digest = opkeys::digest(&asked.request);
    match replay(rec, asked, &digest)? {
        Some(Ok(operation)) => {
            return Ok(Decision::Posted(Box::new(Posted {
                operation,
                dispatch: Vec::new(),
                home_name: home_name(rec, cid)?,
            })));
        }
        Some(Err(body)) => return Ok(Decision::Refused { status: 422, body }),
        None => {}
    }
    if !found(rec, PARTICIPANT, &[Param::Text(&asked.author)])? {
        return fwd("an author who is not a current Participant");
    }
    for spec in &asked.specs {
        if !found(rec, PARTICIPANT, &[Param::Text(&spec.participant)])? {
            return fwd("an addressee who is not a current Participant");
        }
    }
    for topic in &asked.topics {
        let home = links_from(rec, topic, TOPIC_OF)?.into_iter().next();
        if home.map(|(_, to)| to).as_deref() != Some(cid) {
            return fwd("a Topic that isn't of this Conversation");
        }
    }
    let Some((version, kind)) = definition(rec, CONTRIBUTION)? else {
        return fwd("no contribution Kind");
    };
    match kind.get("fields") {
        None | Some(Py::None) => {}
        Some(Py::List(fields)) => {
            for want in ["parts", "addressed_to"] {
                if !fields.iter().any(|field| field.as_str() == Some(want)) {
                    return fwd("a Kind whose fields don't hold a Turn");
                }
            }
        }
        Some(_) => return fwd("a Kind's fields this can't read"),
    }
    rec.tx.ensure_writable(&[cid])?;
    let by_owner = owner(rec)?.as_deref() == Some(asked.author.as_str());
    let turn = (world.new_id)("ent");
    rec.tx.append_entry(&EntryRecord {
        id: turn.clone(),
        family: "entry".into(),
        def_name: Some(CONTRIBUTION.into()),
        def_version: Some(version),
        body: dict([
            ("parts", Py::List(asked.parts.clone())),
            ("addressed_to", Py::List(asked.addressed_to.clone())),
        ]),
        attributed_to: asked.author.clone(),
        written_by: Some(UNATTRIBUTED.into()),
        recorded_at: world.now,
        origin: None,
        link_from: None,
        link_to: None,
        link_relation: None,
        link_relation_version: None,
    })?;
    link(
        rec,
        world,
        &turn,
        cid,
        IN_CONVERSATION,
        "said here",
        &asked.author,
        Some(UNATTRIBUTED),
    )?;
    let mut filed: Vec<&str> = Vec::new();
    for topic in &asked.topics {
        // `assign_topic` files once: a Topic named twice is one filing.
        if !filed.contains(&topic.as_str()) {
            link(rec, world, &turn, topic, ABOUT_TOPIC, "about this topic", "human", None)?;
            filed.push(topic);
        }
    }
    act(
        rec,
        world,
        asked,
        &turn,
        "turn-said",
        asked.because.clone(),
        None,
        Vec::new(),
        dict([("action", Py::str(ACTION))]),
    )?;
    let mut owed = Vec::new();
    let mut authority = Vec::new();
    for spec in &asked.specs {
        let Ok((expectation, plan)) = owe(rec, world, asked, spec, &turn, by_owner)? else {
            return Ok(Decision::NeedsOffers);
        };
        authority.push((expectation.clone(), plan));
        owed.push(expectation);
    }
    let mut number = 0;
    rec.tx.query(
        NUMBER,
        &[Param::Text(cid), Param::Text(&turn)],
        &mut |row| {
            number = row.value(0)?.integer().unwrap_or(0);
            Ok(Flow::Stop)
        },
    )?;
    let operation = dict([
        ("turn", Py::str(&turn)),
        ("number", Py::int(number)),
        ("action", Py::str(ACTION)),
        ("dispatched", Py::int(asked.specs.len())),
        (
            "expectations",
            Py::List(owed.iter().map(Py::str).collect()),
        ),
        ("authority", Py::Dict(authority)),
    ]);
    if let Some(op) = asked.op.as_deref() {
        // `anchors.record_outcome`: on no Turn, about the record ids the answer names.
        let about = match &operation {
            Py::Dict(items) => items
                .iter()
                .filter(|(_, value)| value.as_str().is_some_and(|id| id.starts_with("ent-")))
                .map(|(_, value)| value.clone())
                .take(8)
                .collect(),
            _ => Vec::new(),
        };
        rec.tx.append_act(&ActRecord {
            id: (world.new_id)("opr"),
            at: world.now,
            actor: asked.author.clone(),
            act: KEYED.into(),
            conversation: Some(cid.to_owned()),
            about: Some(Py::List(about)),
            detail: Some(dict([
                ("op", Py::str(op)),
                ("digest", Py::str(&digest)),
                ("result", operation.clone()),
            ])),
            ..ActRecord::default()
        })?;
    }
    let home_name = home_name(rec, cid)?;
    Ok(Decision::Posted(Box::new(Posted {
        operation,
        dispatch: owed,
        home_name,
    })))
}

/// What the post door answers for a recorded post (`fluid.commands._posted`): the post's place,
/// the operation's own answer whole beside it, and the change cursor read after the commit.
pub fn answer(conversation: &str, posted: &Posted, cursor: Option<Py>) -> Py {
    let operation = &posted.operation;
    let field = |name: &str| operation.get(name).cloned().unwrap_or(Py::None);
    let mut out = vec![
        ("post".to_owned(), field("turn")),
        ("home".into(), Py::str(conversation)),
        ("home_name".into(), Py::str(&posted.home_name)),
        ("number".into(), field("number")),
        ("action".into(), field("action")),
        ("expectations".into(), field("expectations")),
        ("dispatched".into(), field("dispatched")),
        (
            "replayed".into(),
            Py::Bool(operation.get("replayed").is_some_and(Py::truthy)),
        ),
    ];
    if let Some(cursor) = cursor {
        out.push(("cursor".into(), cursor));
    }
    out.push(("operation".into(), operation.clone()));
    Py::Dict(out)
}

/// One post, decided and written in one writer job. Anything but [`Decision::Posted`] leaves
/// nothing written: the job rolls back, whatever it had appended.
pub fn job(
    tx: &mut Txn<'_>,
    asked: &Asked,
    world: &mut World<'_>,
) -> Result<Decision, WriteError> {
    let mut rec = Rec::new(tx, world.root);
    match decide(&mut rec, asked, world) {
        Ok(decision) => Ok(decision),
        Err(Stop::Forward(why)) => Ok(Decision::Forward(why)),
        Err(Stop::Write(error)) => Err(error),
    }
}

/// [`job`] on the writer. `new_id` and `now` are the caller's, so parity tests can pin them.
pub fn run(
    writer: &Writer,
    asked: Asked,
    root: PathBuf,
    now: f64,
    mut new_id: Box<dyn FnMut(&str) -> String + Send>,
    offers: Option<Vec<NodeOffer>>,
) -> Result<Decision, WriteError> {
    let rolled_back: Arc<Mutex<Option<Decision>>> = Arc::default();
    let said = rolled_back.clone();
    let ran = writer.run(move |tx| {
        let mut world = World {
            root: &root,
            now,
            new_id: &mut *new_id,
            offers: offers.as_deref(),
        };
        match job(tx, &asked, &mut world)? {
            posted @ Decision::Posted(_) => Ok(posted),
            // An error rolls the job back; what it decided is carried out beside it.
            other => {
                *said.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(other);
                Err(WriteError::Refused {
                    detail: "agent post: nothing to write".into(),
                })
            }
        }
    });
    match rolled_back
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take()
    {
        Some(decision) => Ok(decision),
        None => ran,
    }
}

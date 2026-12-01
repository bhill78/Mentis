//! Fluid's post commands (`mentis/fluid/commands.py`, M5 §1.4):
//!
//! - `POST /fluid/api/posts/<id>/edit` (`edit_post` -> `versions.edit`)
//! - `POST /fluid/api/posts/<id>/delete` (`delete_post` -> `versions.delete`)
//! - `POST /fluid/api/posts/<id>/topics` (`filing` -> `/api/turns/<id>/topics`)
//! - `POST /fluid/api/posts/<id>/unfile` (`filing` -> `/api/turns/<id>/unfile`)
//! - `POST /fluid/api/posts/<id>/move` (`filing` -> `/api/turns/<id>/move`)
//! - `POST /fluid/api/posts/<id>/reactions` (`react` -> `_anchored` + `anchors.react`)
//! - `POST /fluid/api/posts/<id>/comments` (`comment` -> `_anchored` + `write_post`)
//! - `POST /fluid/api/posts/<id>/deep-dives` (`deep_dive` -> `_anchored` + `anchors.deep_dive`)
//! - `POST /fluid/api/posts/<id>/address` (`address_post` -> `posting.address`)
//! - `POST /fluid/api/reactions/<id>/withdraw` (`withdraw_reaction` -> `versions.delete`)
//!
//! Every write commits in one writer transaction (`BEGIN IMMEDIATE`), checks attribution, version
//! and inert-deletion rules in Python's order, and hands any recorded request to native dispatch
//! only after the transaction is durable.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use mentis_ops::rules;
use mentis_record::pyjson::{self, Py, dict};
use mentis_record::write::opkeys;
use mentis_record::write::{ActRecord, EntryRecord, Txn, WriteError, Writer};
use mentis_record::{Flow, Id, Param, Value};
use serde_json::Value as Json;

use crate::agent_post::{self, World};
use crate::artifacts::{InTxn, R, Rec, Stop, fwd, json_col, text_col};
use crate::leases::is_py_space;
use crate::mars::NodeOffer;
use crate::turns::{CONTRIBUTION, CONVERSATION, IN_CONVERSATION, SUPERSEDES, definition, links_from};

const UNATTRIBUTED: &str = "unattributed-local-request";
const KEYED: &str = "operation-keyed";
const DELETION: &str = "deletion";
const TOPIC: &str = "topic";
const ANCHOR: &str = "anchor";
const REACTION: &str = "reaction";
const PARTICIPANT: &str = "participant";
const ABOUT_TOPIC: &str = "about-topic";
const TOPIC_OF: &str = "topic-of";
const LINKED_INTO: &str = "linked-into";
const ANCHORS_IN: &str = "anchors-in";
const REACTS_TO: &str = "reacts-to";
const OPENED_FROM: &str = "opened-from";
const REPLIES_TO: &str = "replies-to";
const ESTABLISHES: &str = "establishes";
const PARTICIPATES_IN: &str = "participates-in";
const RECORD_ONLY: &str = "record-only";
const ASK_PARTICIPANT: &str = "ask-participant";

const ENTRY_ROW: &str = "SELECT family, def_name, link_from, link_to, link_relation, body, \
    attributed_to, written_by, recorded_at FROM entry WHERE id = ?1";
const FILING_LINKS: &str = "SELECT id, link_to, link_relation, body, attributed_to, recorded_at \
    FROM entry WHERE link_from = ?1 AND link_relation IN ('about-topic', 'linked-into') ORDER BY seq";
const SUPERSEDES_REASON: &str = "SELECT body FROM entry WHERE link_from = ?1 AND link_to = ?2 \
    AND link_relation = (SELECT json_extract(body, '$.relation') FROM entry \
      WHERE family = 'definition' AND json_extract(body, '$.substrate_role') = 'supersedes' \
      ORDER BY seq LIMIT 1) ORDER BY seq LIMIT 1";
const REACTION_CHANGES: &str =
    "SELECT about FROM operational WHERE actor = ?1 AND act = 'reaction-changed' ORDER BY seq";
const PRIOR_KEY: &str = "SELECT id, detail FROM operational INDEXED BY idx_operational_actor \
    WHERE actor = ?1 AND act = 'operation-keyed' AND json_extract(detail, '$.op') = ?2 ORDER BY seq";
const MANAGED_ON_TURN: &str = "SELECT 1 FROM operational WHERE turn = ?1 \
    AND act IN ('magnet-context-execution', 'agent-request-routed') LIMIT 1";

pub const STATEMENTS: [&str; 6] = [
    ENTRY_ROW,
    FILING_LINKS,
    SUPERSEDES_REASON,
    REACTION_CHANGES,
    PRIOR_KEY,
    MANAGED_ON_TURN,
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Edit(String),
    Delete(String),
    Topics(String),
    Unfile(String),
    Move(String),
    Reactions(String),
    Comments(String),
    DeepDives(String),
    Address(String),
    WithdrawReaction(String),
}

pub fn parse_path(path: &str) -> Option<Command> {
    if let Some(rest) = path.strip_prefix("/fluid/api/posts/") {
        let (tid, verb) = rest.split_once('/')?;
        if tid.is_empty() || tid.contains('/') || verb.contains('/') {
            return None;
        }
        return match verb {
            "edit" => Some(Command::Edit(tid.to_owned())),
            "delete" => Some(Command::Delete(tid.to_owned())),
            "topics" => Some(Command::Topics(tid.to_owned())),
            "unfile" => Some(Command::Unfile(tid.to_owned())),
            "move" => Some(Command::Move(tid.to_owned())),
            "reactions" => Some(Command::Reactions(tid.to_owned())),
            "comments" => Some(Command::Comments(tid.to_owned())),
            "deep-dives" => Some(Command::DeepDives(tid.to_owned())),
            "address" => Some(Command::Address(tid.to_owned())),
            _ => None,
        };
    }
    if let Some(rest) = path.strip_prefix("/fluid/api/reactions/") {
        let (rid, verb) = rest.split_once('/')?;
        if !rid.is_empty() && !rid.contains('/') && verb == "withdraw" {
            return Some(Command::WithdrawReaction(rid.to_owned()));
        }
    }
    None
}

pub fn addresses_an_agent(cmd: &Command, body: &Json) -> bool {
    matches!(cmd, Command::Address(_))
        && body.get("action").and_then(Json::as_str) == Some(ASK_PARTICIPANT)
}

#[derive(Clone, Debug)]
pub struct Done {
    pub body: Py,
    pub dispatch: Vec<String>,
}

#[derive(Clone, Debug)]
pub enum Decision {
    Done(Done),
    Refused { status: u16, body: Py },
    NeedsOffers,
    Forward(&'static str),
}

#[derive(Clone, Debug)]
struct Row {
    family: Option<String>,
    def_name: Option<String>,
    link_from: Option<String>,
    link_to: Option<String>,
    link_relation: Option<String>,
    body: Py,
    attributed_to: Option<String>,
    written_by: Option<String>,
    recorded_at: f64,
}

impl Row {
    fn is_node(&self) -> bool {
        self.family.as_deref() == Some("entry") && self.link_relation.is_none()
    }

    fn is_kind(&self, kind: &str) -> bool {
        self.is_node() && self.def_name.as_deref() == Some(kind)
    }

    fn is_deletion(&self) -> bool {
        self.is_kind(DELETION)
    }
}

fn entry_row(rec: &mut Rec<'_, '_>, id: &str) -> R<Option<Row>> {
    if id.is_empty() {
        return Ok(None);
    }
    let mut got = None;
    let mut odd = false;
    rec.tx.query(ENTRY_ROW, &[Param::Text(id)], &mut |row| {
        let Some(body) = json_col(row, 5)? else {
            odd = true;
            return Ok(Flow::Stop);
        };
        let recorded_at = match row.value(8)? {
            Value::Real(x) => x,
            Value::Integer(n) => n as f64,
            _ => 0.0,
        };
        got = Some(Row {
            family: text_col(row, 0)?,
            def_name: text_col(row, 1)?,
            link_from: text_col(row, 2)?,
            link_to: text_col(row, 3)?,
            link_relation: text_col(row, 4)?,
            body,
            attributed_to: text_col(row, 6)?,
            written_by: text_col(row, 7)?,
            recorded_at,
        });
        Ok(Flow::Stop)
    })?;
    if odd {
        return fwd("an entry body this can't read");
    }
    Ok(got)
}

fn py_strip(s: &str) -> &str {
    s.trim_matches(is_py_space)
}

fn json_py(value: &Json) -> Option<Py> {
    pyjson::loads(&value.to_string())
}

fn bad_request(error: impl Into<String>) -> Decision {
    Decision::Refused {
        status: 400,
        body: dict([
            ("error", Py::str(error.into())),
            ("kind", Py::str("BadRequest")),
        ]),
    }
}

fn value_error(error: impl Into<String>) -> Decision {
    Decision::Refused {
        status: 400,
        body: dict([
            ("error", Py::str(error.into())),
            ("kind", Py::str("ValueError")),
        ]),
    }
}

fn not_a_post(tid: &str) -> Decision {
    Decision::Refused {
        status: 404,
        body: dict([
            ("error", Py::str(format!("{tid} is not a post in this record"))),
            ("kind", Py::str("NotFound")),
            ("post", Py::str(tid)),
        ]),
    }
}

fn refused_dict(mut body: Py) -> Decision {
    let status = body
        .get("status")
        .and_then(|v| match v {
            Py::Int(s) => s.parse::<u16>().ok(),
            _ => None,
        })
        .unwrap_or(422);
    body.set("refused", Py::Bool(true));
    Decision::Refused { status, body }
}

fn line_of(rec: &mut Rec<'_, '_>, id: &str) -> R<Option<rules::Line>> {
    let ids = [Id(id.to_owned())];
    let mut scope = InTxn {
        tx: &mut *rec.tx,
        n: 0,
    };
    let mut lines = rules::lines_of(&mut scope, &ids).map_err(|e| {
        Stop::Write(WriteError::Refused {
            detail: e.to_string(),
        })
    })?;
    Ok(lines.remove(&ids[0]))
}

fn standing_of(rec: &mut Rec<'_, '_>, id: &str) -> R<rules::Standing> {
    let ids = [Id(id.to_owned())];
    let mut scope = InTxn {
        tx: &mut *rec.tx,
        n: 0,
    };
    let mut map = rules::standing_many(&mut scope, &ids, None).map_err(|e| {
        Stop::Write(WriteError::Refused {
            detail: e.to_string(),
        })
    })?;
    Ok(map.remove(&ids[0]).unwrap_or_else(|| rules::Standing {
        entry: Id(id.to_owned()),
        stands: false,
        established_by: Vec::new(),
        superseded_by: Vec::new(),
        incoming: Vec::new(),
    }))
}

fn standing_py(rec: &mut Rec<'_, '_>, id: &str) -> R<Py> {
    let st = standing_of(rec, id)?;
    Ok(dict([
        ("entry", Py::str(&st.entry.0)),
        ("stands", Py::Bool(st.stands)),
        (
            "established_by",
            Py::List(st.established_by.iter().map(|i| Py::str(&i.0)).collect()),
        ),
        (
            "superseded_by",
            Py::List(st.superseded_by.iter().map(|i| Py::str(&i.0)).collect()),
        ),
        (
            "incoming",
            Py::Dict(
                st.incoming
                    .iter()
                    .map(|(rel, ids)| {
                        (
                            rel.clone(),
                            Py::List(ids.iter().map(|i| Py::str(&i.0)).collect()),
                        )
                    })
                    .collect(),
            ),
        ),
    ]))
}

fn keeps_root_identity(kind: Option<&str>) -> bool {
    matches!(
        kind,
        Some(CONTRIBUTION | TOPIC | CONVERSATION | PARTICIPANT)
    )
}

/// `versions.deletion_of(corpus, eid)`: `(deletion_id, recorded_at, attributed_to)`.
fn deletion_of(rec: &mut Rec<'_, '_>, eid: &str) -> R<Option<(String, Option<f64>, Option<String>)>> {
    let Some(row) = entry_row(rec, eid)? else {
        return Ok(None);
    };
    if !row.is_node() {
        return Ok(None);
    }
    if keeps_root_identity(row.def_name.as_deref()) {
        if let Some(line) = line_of(rec, eid)?
            && let Some(d) = line.deletion
        {
            return Ok(Some((d.id, Some(d.recorded_at), d.attributed_to)));
        }
        return Ok(None);
    }
    let st = standing_of(rec, eid)?;
    for sb in st.superseded_by {
        if let Some(r) = entry_row(rec, &sb.0)?
            && r.is_deletion()
        {
            return Ok(Some((sb.0, Some(r.recorded_at), r.attributed_to)));
        }
    }
    Ok(None)
}

/// `versions.line_deletion(corpus, eid)`: `(deletion_id, recorded_at, attributed_to)`.
fn line_deletion(rec: &mut Rec<'_, '_>, eid: &str) -> R<Option<(String, f64, Option<String>)>> {
    let mut seen: HashSet<String> = HashSet::from([eid.to_owned()]);
    let mut todo = vec![eid.to_owned()];
    let mut found: Option<(String, f64, Option<String>)> = None;
    while let Some(cur) = todo.pop() {
        let st = standing_of(rec, &cur)?;
        for nxt in st.superseded_by {
            if !seen.insert(nxt.0.clone()) {
                continue;
            }
            let Some(r) = entry_row(rec, &nxt.0)? else {
                continue;
            };
            if r.is_deletion() {
                if found.as_ref().is_none_or(|earlier| r.recorded_at < earlier.1) {
                    found = Some((nxt.0, r.recorded_at, r.attributed_to));
                }
            } else {
                todo.push(nxt.0);
            }
        }
        if seen.len() > 512 {
            return fwd("a line with more than 512 versions");
        }
    }
    Ok(found)
}

fn anchor_turn(rec: &mut Rec<'_, '_>, aid: &str) -> R<Option<String>> {
    Ok(links_from(rec, aid, ANCHORS_IN)?
        .into_iter()
        .next()
        .map(|(_, to)| to))
}

fn conversation_of(rec: &mut Rec<'_, '_>, turn: &str) -> R<Option<String>> {
    Ok(links_from(rec, turn, IN_CONVERSATION)?
        .into_iter()
        .next()
        .map(|(_, to)| to))
}

fn conversation_of_topic(rec: &mut Rec<'_, '_>, topic: &str) -> R<Option<String>> {
    Ok(links_from(rec, topic, TOPIC_OF)?
        .into_iter()
        .next()
        .map(|(_, to)| to))
}

fn source_deletion(
    rec: &mut Rec<'_, '_>,
    sel: &Py,
    root: Option<&str>,
) -> R<Option<(String, Option<f64>)>> {
    let vid = sel.get("version").and_then(Py::as_str);
    for x in [root, vid].into_iter().flatten() {
        if !x.is_empty()
            && let Some(r) = entry_row(rec, x)?
            && let Some(act) = r.body.get("erased").and_then(Py::as_str)
        {
            return Ok(Some((act.to_owned(), None)));
        }
    }
    for x in [root, vid].into_iter().flatten() {
        if !x.is_empty()
            && let Some((del_id, del_at, _)) = deletion_of(rec, x)?
        {
            return Ok(Some((del_id, del_at)));
        }
    }
    Ok(None)
}

/// `versions.inert_refusal(corpus, *ids)`.
pub(crate) fn inert_refusal(rec: &mut Rec<'_, '_>, ids: &[Option<&str>]) -> R<Option<Py>> {
    for eid in ids.iter().copied().flatten() {
        if eid.is_empty() {
            continue;
        }
        let Some(e) = entry_row(rec, eid)? else {
            continue;
        };
        if e.is_deletion() {
            return Ok(Some(dict([
                (
                    "error",
                    Py::str(
                        "that is the record of a deletion, not material; it cannot be established, replaced, edited or used as support",
                    ),
                ),
                ("entry", Py::str(eid)),
                ("deletion", Py::str(eid)),
            ])));
        }
        if e.link_relation.is_some()
            && let Some(from_id) = e.link_from.as_deref()
            && let Some(src) = entry_row(rec, from_id)?
            && src.is_deletion()
        {
            return Ok(Some(dict([
                (
                    "error",
                    Py::str(
                        "that link records a deletion. Deleted material is not restored in place: write it again as new material, with its own provenance",
                    ),
                ),
                ("entry", Py::str(eid)),
                ("deletion", Py::str(from_id)),
            ])));
        }
        if e.is_kind(ANCHOR) {
            let root = anchor_turn(rec, eid)?;
            let sel = e
                .body
                .get("selector")
                .filter(|s| s.is_dict())
                .cloned()
                .unwrap_or_else(|| dict([]));
            let vid = sel.get("version").and_then(Py::as_str);
            let anchored = root.as_deref().or(vid);
            if let Some((del_id, del_at)) = source_deletion(rec, &sel, root.as_deref())? {
                return Ok(Some(dict([
                    (
                        "error",
                        Py::str(
                            "that anchors material that was deleted. What is attached to it stays as history, but it is not used as new support, provenance or interaction",
                        ),
                    ),
                    ("entry", Py::str(eid)),
                    ("deletion", Py::str(&del_id)),
                    ("deleted_at", del_at.map_or(Py::None, Py::Float)),
                    ("anchored", anchored.map_or(Py::None, Py::str)),
                ])));
            }
        }
        if e.is_node() {
            if let Some((del_id, del_at, _)) = deletion_of(rec, eid)? {
                return Ok(Some(dict([
                    (
                        "error",
                        Py::str(
                            "that was deleted. It has no current standing or effect and is not used as new support or provenance; if its content is wanted again, write it again as new material",
                        ),
                    ),
                    ("entry", Py::str(eid)),
                    ("deletion", Py::str(&del_id)),
                    ("deleted_at", del_at.map_or(Py::None, Py::Float)),
                ])));
            }
            if let Some((del_id, del_at, _)) = line_deletion(rec, eid)? {
                return Ok(Some(dict([
                    (
                        "error",
                        Py::str(
                            "that is an earlier version of an item that was later deleted. The item has no current standing or effect, and nothing is written onto any version of it; if its content is wanted again, write it again as new material",
                        ),
                    ),
                    ("entry", Py::str(eid)),
                    ("deletion", Py::str(&del_id)),
                    ("deleted_at", Py::Float(del_at)),
                ])));
            }
        }
    }
    Ok(None)
}

/// `anchored.post_of(corpus, tid)`.
fn the_post(rec: &mut Rec<'_, '_>, tid: &str) -> R<Option<Row>> {
    let Some(row) = entry_row(rec, tid)? else {
        return Ok(None);
    };
    if !row.is_kind(CONTRIBUTION) {
        return Ok(None);
    }
    let Some(line) = line_of(rec, tid)? else {
        return Ok(None);
    };
    if line.root != tid {
        return Ok(None);
    }
    Ok(Some(row))
}

/// `mentis.web._attributed(body, key, corpus=corpus)`.
fn attributed(rec: &mut Rec<'_, '_>, body: &Json, key: &str) -> R<Result<String, Py>> {
    let raw = body.get(key);
    if let Some(Json::String(s)) = raw {
        let trimmed = py_strip(s);
        if !trimmed.is_empty() {
            if entry_row(rec, trimmed)?.is_none() {
                return Ok(Err(dict([
                    (
                        "error",
                        Py::str(
                            "the record holds nothing by that id, so it cannot say who this act is by. An attribution it cannot resolve is traceable to nobody.",
                        ),
                    ),
                    ("field", Py::str(key)),
                    ("given", Py::str(trimmed)),
                ])));
            }
            return Ok(Ok(trimmed.to_owned()));
        }
    }
    let given = raw.and_then(json_py).unwrap_or(Py::None);
    Ok(Err(dict([
        (
            "error",
            Py::str(format!(
                "this writes to the record, so it needs to say who it is by. Name the Participant in `{key}`: there is no honest default for who did something."
            )),
        ),
        ("field", Py::str(key)),
        ("given", given),
    ])))
}

fn append_entry(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    kind: &str,
    body: Py,
    attributed_to: &str,
    written_by: Option<&str>,
    origin: Option<&str>,
) -> R<String> {
    let Some((version, _)) = definition(rec, kind)? else {
        return fwd("a Kind the record doesn't define");
    };
    let id = (world.new_id)("ent");
    rec.tx.append_entry(&EntryRecord {
        id: id.clone(),
        family: "entry".into(),
        def_name: Some(kind.into()),
        def_version: Some(version),
        body,
        attributed_to: attributed_to.into(),
        written_by: written_by.map(str::to_owned),
        recorded_at: world.now,
        origin: origin.map(str::to_owned),
        link_from: None,
        link_to: None,
        link_relation: None,
        link_relation_version: None,
    })?;
    Ok(id)
}

#[allow(clippy::too_many_arguments)]
fn append_link(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    from: &str,
    to: &str,
    relation: &str,
    reason: &str,
    attributed_to: &str,
    written_by: Option<&str>,
) -> R<String> {
    let Some(version) = rec.relation_version(relation)? else {
        return fwd("a relation the record doesn't define");
    };
    let id = (world.new_id)("ent");
    rec.tx.append_entry(&EntryRecord {
        id: id.clone(),
        family: "entry".into(),
        def_name: Some(relation.into()),
        def_version: Some(version),
        body: dict([("reason", Py::str(reason))]),
        attributed_to: attributed_to.into(),
        written_by: written_by.map(str::to_owned),
        recorded_at: world.now,
        origin: None,
        link_from: Some(from.into()),
        link_to: Some(to.into()),
        link_relation: Some(relation.into()),
        link_relation_version: Some(version),
    })?;
    Ok(id)
}

#[allow(clippy::too_many_arguments)]
fn append_act(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    actor: &str,
    act: &str,
    conversation: Option<&str>,
    turn: Option<&str>,
    because: Option<&str>,
    caused_by: Option<&str>,
    about: Vec<Py>,
    detail: Option<Py>,
) -> R<String> {
    let id = (world.new_id)("opr");
    rec.tx.append_act(&ActRecord {
        id: id.clone(),
        at: world.now,
        actor: actor.into(),
        act: act.into(),
        conversation: conversation.map(str::to_owned),
        turn: turn.map(str::to_owned),
        because: because.map(str::to_owned),
        caused_by: caused_by.map(str::to_owned),
        about: Some(Py::List(about)),
        detail,
        ..ActRecord::default()
    })?;
    Ok(id)
}

// -- opkeys (`anchors.prior_outcome` and `anchors.record_outcome`) -------------------------------

fn prior_outcome(
    rec: &mut Rec<'_, '_>,
    actor: &str,
    op_val: Option<&Json>,
    request: &Py,
) -> R<Option<Result<Py, Py>>> {
    let Some(raw) = op_val else {
        return Ok(None);
    };
    if raw.is_null() {
        return Ok(None);
    }
    if raw.as_str() == Some("") {
        return Ok(None);
    }
    let Some(op) = raw
        .as_str()
        .filter(|s| !py_strip(s).is_empty() && s.chars().count() <= 200)
    else {
        return Ok(Some(Err(dict([(
            "error",
            Py::str("an operation key is a non-empty string of at most 200 characters"),
        )]))));
    };
    let wanted = opkeys::digest(request);
    let mut prior = None;
    let mut odd = false;
    rec.tx.query(
        PRIOR_KEY,
        &[Param::Text(actor), Param::Text(op)],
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
    if detail.get("digest").and_then(Py::as_str) != Some(wanted.as_str()) {
        return Ok(Some(Err(dict([
            (
                "error",
                Py::str(
                    "this operation key was already used for a different request; nothing was written. A new occurrence uses a new key",
                ),
            ),
            ("op", Py::str(op)),
            ("first", Py::str(first)),
        ]))));
    }
    let Some(mut result @ Py::Dict(_)) = detail.get("result").cloned() else {
        return fwd("an operation key without its result");
    };
    result.set("replayed", Py::Bool(true));
    Ok(Some(Ok(result)))
}

fn record_keyed_outcome(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    actor: &str,
    op: &str,
    request: &Py,
    result: &Py,
    conversation: Option<&str>,
) -> R<String> {
    let digest = opkeys::digest(request);
    let about = match result {
        Py::Dict(items) => items
            .iter()
            .filter(|(_, value)| value.as_str().is_some_and(|id| id.starts_with("ent-")))
            .map(|(_, value)| value.clone())
            .take(8)
            .collect(),
        _ => Vec::new(),
    };
    append_act(
        rec,
        world,
        actor,
        KEYED,
        conversation,
        None,
        None,
        None,
        about,
        Some(dict([
            ("op", Py::str(op)),
            ("digest", Py::str(&digest)),
            ("result", result.clone()),
        ])),
    )
}

// -- edit & delete (`versions.edit`, `versions.delete`, `versions.history_view`) -----------------

const REFERENCE_PARTS: [&str; 5] = ["topic", "turn", "conversation", "acquired", "object"];

/// `versions.reparted(parts, text)`.
fn reparted(parts: &[Py], text: &str) -> Vec<Py> {
    let mut refs = Vec::new();
    let mut kept = Vec::new();
    for p in parts {
        let kind = p.get("type").and_then(Py::as_str).unwrap_or("");
        if REFERENCE_PARTS.contains(&kind) {
            if p.get("text")
                .and_then(Py::as_str)
                .is_some_and(|t| !t.is_empty())
            {
                refs.push(p.clone());
            }
        } else if kind != "text" {
            kept.push(p.clone());
        }
    }
    let mut out = Vec::new();
    let mut rest = text;
    for r in refs {
        let r_text = r.get("text").and_then(Py::as_str).unwrap_or("");
        let Some(at) = rest.find(r_text) else {
            continue;
        };
        let r_len = r_text.len();
        if at > 0 {
            out.push(dict([("type", Py::str("text")), ("text", Py::str(&rest[..at]))]));
        }
        out.push(r);
        rest = &rest[at + r_len..];
    }
    if !rest.is_empty() || out.is_empty() {
        out.push(dict([("type", Py::str("text")), ("text", Py::str(rest))]));
    }
    out.extend(kept);
    out
}

/// `versions.history_view(corpus, tid, alias=cv.alias)`.
fn history_view(rec: &mut Rec<'_, '_>, tid: &str) -> R<Py> {
    let Some(line) = line_of(rec, tid)? else {
        return fwd("no lineage for Turn");
    };
    let mut deletion = match &line.deletion {
        Some(d) => {
            let Some(body) = pyjson::loads(&d.body_json) else {
                return fwd("unreadable deletion body");
            };
            Some((d.id.clone(), d.recorded_at, d.attributed_to.clone(), body))
        }
        None => None,
    };
    if deletion.is_none() && !line.versions.is_empty() {
        if let Some((del_id, del_at, del_by)) = line_deletion(rec, &line.root)? {
            let body = entry_row(rec, &del_id)?
                .map(|r| r.body)
                .unwrap_or_else(|| dict([]));
            deletion = Some((del_id, del_at, del_by, body));
        }
    }
    let mut rows = Vec::with_capacity(line.versions.len());
    for (i, v) in line.versions.iter().enumerate() {
        let Some(v_body) = pyjson::loads(&v.body_json) else {
            return fwd("unreadable version body");
        };
        let written_by = entry_row(rec, &v.id)?.and_then(|r| r.written_by);
        let by = v.attributed_to.as_deref();
        let by_alias = match by {
            Some(actor) => Py::str(crate::contribute::alias(rec, actor)?),
            None => Py::None,
        };
        let mut because = Py::None;
        if i > 0 {
            let older = line.versions[i - 1].id.as_str();
            let mut link_body = None;
            rec.tx.query(
                SUPERSEDES_REASON,
                &[Param::Text(&v.id), Param::Text(older)],
                &mut |row| {
                    link_body = json_col(row, 0)?;
                    Ok(Flow::Stop)
                },
            )?;
            if let Some(b) = link_body {
                because = b.get("reason").cloned().unwrap_or(Py::None);
            }
        }
        rows.push(dict([
            ("entry", Py::str(&v.id)),
            ("version", Py::int(i + 1)),
            ("body", v_body),
            ("at", Py::Float(v.recorded_at)),
            ("by", Py::opt_str(by)),
            ("by_alias", by_alias),
            ("written_by", Py::opt_str(written_by.as_deref())),
            ("because", because),
            (
                "current",
                Py::Bool(i + 1 == line.versions.len() && deletion.is_none()),
            ),
        ]));
    }
    let deleted = match deletion {
        None => Py::None,
        Some((record, at, by, body)) => {
            let by_alias = match by.as_deref() {
                Some(actor) => Py::str(crate::contribute::alias(rec, actor)?),
                None => Py::None,
            };
            let reason = body
                .get("reason")
                .filter(|r| r.truthy())
                .cloned()
                .unwrap_or(Py::None);
            dict([
                ("record", Py::str(&record)),
                ("at", Py::Float(at)),
                ("by", Py::opt_str(by.as_deref())),
                ("by_alias", by_alias),
                ("because", reason),
            ])
        }
    };
    Ok(dict([
        ("entry", Py::str(tid)),
        ("versions", Py::List(rows)),
        (
            "current",
            Py::opt_str(line.versions.last().map(|v| v.id.as_str())),
        ),
        ("deleted", deleted),
    ]))
}

fn edit_post(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    tid: &str,
    body: &Json,
) -> R<Decision> {
    let Some(root) = the_post(rec, tid)? else {
        return Ok(not_a_post(tid));
    };
    let by = match attributed(rec, body, "attributed_to")? {
        Ok(by) => by,
        Err(refusal) => return Ok(refused_dict(refusal)),
    };
    let because = match body.get("because") {
        None | Some(Json::Null) => None,
        Some(Json::String(s)) if !s.is_empty() => Some(s.as_str()),
        Some(Json::String(_)) => None,
        Some(_) => return fwd("non-string because on edit"),
    };
    if let Some(refusal) = inert_refusal(rec, &[Some(tid)])? {
        return Ok(refused_dict(refusal));
    }
    if Some(by.as_str()) != root.attributed_to.as_deref() {
        return Ok(refused_dict(dict([
            (
                "error",
                Py::str("only the author of a Turn can edit it: a Turn is what they said"),
            ),
            ("entry", Py::str(tid)),
            ("author", Py::opt_str(root.attributed_to.as_deref())),
        ])));
    }
    let text = match body.get("text") {
        Some(Json::String(s)) if !py_strip(s).is_empty() => s.as_str(),
        _ => {
            return Ok(refused_dict(dict([
                (
                    "error",
                    Py::str("an edited Turn says something; to take it back, delete it"),
                ),
                ("entry", Py::str(tid)),
            ])));
        }
    };
    let Some(line) = line_of(rec, tid)? else {
        return fwd("no lineage for Turn");
    };
    let Some(head_entry) = line.versions.last() else {
        return fwd("empty lineage for Turn");
    };
    let head_id = head_entry.id.clone();
    let Some(head_body) = pyjson::loads(&head_entry.body_json) else {
        return fwd("unreadable head body");
    };
    let old_parts = match head_body.get("parts") {
        None | Some(Py::None) => Vec::new(),
        Some(Py::List(p)) => p.clone(),
        Some(_) => return fwd("head parts not a list"),
    };
    let new_parts = reparted(&old_parts, text);
    if Py::List(new_parts.clone()) == Py::List(old_parts) {
        return Ok(refused_dict(dict([
            ("error", Py::str("nothing changed")),
            ("entry", Py::str(tid)),
        ])));
    }
    let addressed_to = match head_body.get("addressed_to") {
        None | Some(Py::None) => Vec::new(),
        Some(Py::List(a)) => a.clone(),
        Some(_) => return fwd("addressed_to not a list"),
    };
    let head_stands = standing_of(rec, &head_id)?.stands;
    let new_body = dict([
        ("parts", Py::List(new_parts)),
        ("addressed_to", Py::List(addressed_to)),
    ]);
    let conv = conversation_of(rec, tid)?;
    let new_id = append_entry(
        rec,
        world,
        CONTRIBUTION,
        new_body,
        &by,
        Some(UNATTRIBUTED),
        None,
    )?;
    let established = if head_stands {
        Some(append_link(
            rec,
            world,
            &new_id,
            &new_id,
            ESTABLISHES,
            "the current version of material this Kind does not adjudicate; it records deliberate creation and approves nothing",
            &by,
            Some(UNATTRIBUTED),
        )?)
    } else {
        None
    };
    let reason = because.unwrap_or("edited");
    let link_id = append_link(
        rec,
        world,
        &new_id,
        &head_id,
        SUPERSEDES,
        reason,
        &by,
        Some(UNATTRIBUTED),
    )?;
    let oid = append_act(
        rec,
        world,
        &by,
        "turn-edited",
        conv.as_deref(),
        Some(tid),
        because,
        None,
        vec![Py::str(tid), Py::str(&head_id), Py::str(&new_id)],
        Some(dict([
            ("version", Py::str(&new_id)),
            ("replaces", Py::str(&head_id)),
            ("link", Py::str(&link_id)),
            ("established", Py::opt_str(established.as_deref())),
            ("gated", Py::Bool(false)),
        ])),
    )?;
    rec.forget();
    let standing = standing_py(rec, &head_id)?;
    let version_standing = standing_py(rec, &new_id)?;
    let versions = history_view(rec, tid)?;
    Ok(Decision::Done(Done {
        body: dict([
            ("entry", Py::str(tid)),
            ("edited", Py::str(&head_id)),
            ("version", Py::str(&new_id)),
            ("kind", Py::str(CONTRIBUTION)),
            ("act", Py::str(&oid)),
            ("mode", Py::str("edited")),
            ("gated", Py::Bool(false)),
            ("says", Py::str("The new version is current; the old one is kept.")),
            ("standing", standing),
            ("version_standing", version_standing),
            ("versions", versions),
            ("post", Py::str(tid)),
        ]),
        dispatch: Vec::new(),
    }))
}

fn own_changes_of(rec: &mut Rec<'_, '_>, actor: &str) -> R<HashMap<String, String>> {
    let mut out = HashMap::new();
    rec.tx.query(REACTION_CHANGES, &[Param::Text(actor)], &mut |row| {
        if let Some(Py::List(about)) = json_col(row, 0)?
            && about.len() >= 3
            && let (Some(new_id), Some(old_id)) = (about[0].as_str(), about[2].as_str())
        {
            out.insert(old_id.to_owned(), new_id.to_owned());
        }
        Ok(Flow::Continue)
    })?;
    Ok(out)
}

struct OwnLine {
    head: String,
    changed_to: Option<String>,
    withdrawal: Option<String>,
}

fn own_line(rec: &mut Rec<'_, '_>, rid: &str, reactor: &str) -> R<OwnLine> {
    let changed = own_changes_of(rec, reactor)?;
    let mut line = vec![rid.to_owned()];
    while let Some(next) = changed.get(line.last().unwrap()) {
        if line.contains(next) {
            break;
        }
        line.push(next.clone());
    }
    let mut withdrawal = None;
    for x in &line {
        if let Some((del_id, _, del_by)) = deletion_of(rec, x)?
            && del_by.as_deref() == Some(reactor)
        {
            withdrawal = Some(del_id);
            break;
        }
    }
    Ok(OwnLine {
        head: line.last().unwrap().clone(),
        changed_to: line.get(1).cloned(),
        withdrawal,
    })
}

fn delete_entry(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    eid: &str,
    body: &Json,
) -> R<Result<Py, Py>> {
    let by = match attributed(rec, body, "attributed_to")? {
        Ok(by) => by,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let because_str = match body.get("because") {
        None | Some(Json::Null) => None,
        Some(Json::String(s)) => {
            let trimmed = py_strip(s);
            (!trimmed.is_empty()).then_some(trimmed)
        }
        Some(_) => return fwd("non-string because on delete"),
    };
    let Some(root) = entry_row(rec, eid)? else {
        return Ok(Err(dict([
            ("error", Py::str("the record holds no such entry")),
            ("entry", Py::str(eid)),
        ])));
    };
    let kind = root.def_name.clone().unwrap_or_default();
    let is_reaction_occurrence =
        root.is_kind(REACTION) && !links_from(rec, eid, REACTS_TO)?.is_empty();
    let own = if is_reaction_occurrence {
        let reactor = root.attributed_to.as_deref().unwrap_or("");
        Some(own_line(rec, eid, reactor)?)
    } else {
        None
    };
    let already = if let Some((del_id, _, _)) = deletion_of(rec, eid)? {
        Some(del_id)
    } else if let Some(ref o) = own {
        o.withdrawal.clone()
    } else {
        line_deletion(rec, eid)?.map(|(del_id, _, _)| del_id)
    };
    if let Some(del_id) = already {
        return Ok(Err(dict([
            ("error", Py::str("that was already deleted")),
            ("entry", Py::str(eid)),
            ("deletion", Py::str(&del_id)),
        ])));
    }
    let head_id = if keeps_root_identity(Some(&kind)) {
        line_of(rec, eid)?
            .and_then(|l| l.versions.last().map(|v| v.id.clone()))
            .unwrap_or_else(|| eid.to_owned())
    } else {
        eid.to_owned()
    };
    if let Some(ref o) = own {
        if o.changed_to.is_some() {
            return Ok(Err(dict([
                (
                    "error",
                    Py::str("a later version replaced this one; delete the current version instead"),
                ),
                ("entry", Py::str(eid)),
                ("current", Py::str(&o.head)),
            ])));
        }
    } else if !keeps_root_identity(Some(&kind)) && !standing_of(rec, eid)?.superseded_by.is_empty() {
        let current = line_of(rec, eid)?
            .and_then(|l| l.versions.last().map(|v| v.id.clone()))
            .unwrap_or_else(|| eid.to_owned());
        return Ok(Err(dict([
            (
                "error",
                Py::str("a later version replaced this one; delete the current version instead"),
            ),
            ("entry", Py::str(eid)),
            ("current", Py::str(&current)),
        ])));
    }
    let is_turn = kind == CONTRIBUTION;
    let conv = if is_turn {
        conversation_of(rec, eid)?
    } else {
        None
    };
    let reason = because_str.unwrap_or("deleted");
    let record = append_entry(
        rec,
        world,
        DELETION,
        dict([("reason", Py::str(reason))]),
        &by,
        Some(UNATTRIBUTED),
        None,
    )?;
    let link_id = append_link(
        rec,
        world,
        &record,
        &head_id,
        SUPERSEDES,
        reason,
        &by,
        Some(UNATTRIBUTED),
    )?;
    let oid = append_act(
        rec,
        world,
        &by,
        if is_turn {
            "turn-deleted"
        } else {
            "material-deleted"
        },
        conv.as_deref(),
        is_turn.then_some(eid),
        because_str,
        None,
        vec![Py::str(eid), Py::str(&head_id)],
        Some(dict([
            ("deletion", Py::str(&record)),
            ("link", Py::str(&link_id)),
            ("ends", Py::str(&head_id)),
        ])),
    )?;
    rec.forget();
    let standing = standing_py(rec, &head_id)?;
    Ok(Ok(dict([
        ("entry", Py::str(eid)),
        ("deleted", Py::str(&head_id)),
        ("deletion", Py::str(&record)),
        ("link", Py::str(&link_id)),
        ("act", Py::str(&oid)),
        ("kind", Py::str(&kind)),
        ("standing", standing),
        (
            "erases",
            Py::str(
                "nothing. Every version, act and link is still in the record, and history still says what it contributed before this.",
            ),
        ),
    ])))
}

fn delete_post(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    tid: &str,
    body: &Json,
) -> R<Decision> {
    if the_post(rec, tid)?.is_none() {
        return Ok(not_a_post(tid));
    }
    match delete_entry(rec, world, tid, body)? {
        Ok(mut out) => {
            out.set("post", Py::str(tid));
            Ok(Decision::Done(Done {
                body: out,
                dispatch: Vec::new(),
            }))
        }
        Err(refusal) => Ok(refused_dict(refusal)),
    }
}

fn withdraw_reaction(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    rid: &str,
    body: &Json,
) -> R<Decision> {
    let Some(row) = entry_row(rec, rid)? else {
        return Ok(Decision::Refused {
            status: 404,
            body: dict([
                (
                    "error",
                    Py::str(format!("{rid} is not a reaction in this record")),
                ),
                ("kind", Py::str("NotFound")),
                ("reaction", Py::str(rid)),
            ]),
        });
    };
    if !row.is_kind(REACTION) || links_from(rec, rid, REACTS_TO)?.is_empty() {
        return Ok(Decision::Refused {
            status: 404,
            body: dict([
                (
                    "error",
                    Py::str(format!("{rid} is not a reaction in this record")),
                ),
                ("kind", Py::str("NotFound")),
                ("reaction", Py::str(rid)),
            ]),
        });
    }
    if let Some(Json::String(by)) = body.get("attributed_to") {
        let trimmed = py_strip(by);
        if !trimmed.is_empty() && Some(trimmed) != row.attributed_to.as_deref() {
            return Ok(refused_dict(dict([
                (
                    "error",
                    Py::str("only the actor who reacted can withdraw that reaction"),
                ),
                ("reaction", Py::str(rid)),
                ("by", Py::opt_str(row.attributed_to.as_deref())),
            ])));
        }
    }
    let about_aid = row.body.get("about").and_then(Py::as_str).map(str::to_owned);
    let post = match about_aid.as_deref() {
        Some(aid) => anchor_turn(rec, aid)?,
        None => None,
    };
    match delete_entry(rec, world, rid, body)? {
        Ok(mut out) => {
            out.set("reaction", Py::str(rid));
            out.set("post", Py::opt_str(post.as_deref()));
            Ok(Decision::Done(Done {
                body: out,
                dispatch: Vec::new(),
            }))
        }
        Err(refusal) => Ok(refused_dict(refusal)),
    }
}

// -- filing (`topics`, `unfile`, `move`) ---------------------------------------------------------

struct FilingRow {
    id: String,
    to: String,
    relation: String,
    attributed_to: Option<String>,
    recorded_at: f64,
}

fn read_filing_links(rec: &mut Rec<'_, '_>, tid: &str) -> R<Vec<FilingRow>> {
    let mut rows = Vec::new();
    rec.tx.query(FILING_LINKS, &[Param::Text(tid)], &mut |row| {
        let recorded_at = match row.value(5)? {
            Value::Real(x) => x,
            Value::Integer(n) => n as f64,
            _ => 0.0,
        };
        rows.push(FilingRow {
            id: text_col(row, 0)?.unwrap_or_default(),
            to: text_col(row, 1)?.unwrap_or_default(),
            relation: text_col(row, 2)?.unwrap_or_default(),
            attributed_to: text_col(row, 4)?,
            recorded_at,
        });
        Ok(Flow::Continue)
    })?;
    Ok(rows)
}

/// `cv.filing(tid, topic)`: the active `about-topic` link id from `tid` to `topic`, or `None`.
fn current_filing(rec: &mut Rec<'_, '_>, tid: &str, topic: &str) -> R<Option<String>> {
    let links: Vec<String> = links_from(rec, tid, ABOUT_TOPIC)?
        .into_iter()
        .filter(|(_, to)| to == topic)
        .map(|(id, _)| id)
        .collect();
    if links.is_empty() {
        return Ok(None);
    }
    let refs: Vec<&str> = links.iter().map(String::as_str).collect();
    let mut scope = InTxn {
        tx: &mut *rec.tx,
        n: 0,
    };
    let ended = rules::ended(&mut scope, &refs).map_err(|e| {
        Stop::Write(WriteError::Refused {
            detail: e.to_string(),
        })
    })?;
    Ok(links.into_iter().rfind(|id| !ended.contains(id)))
}

/// `cv.linked_into(tid)`.
fn linked_into_now(rec: &mut Rec<'_, '_>, tid: &str) -> R<Vec<String>> {
    let links = links_from(rec, tid, LINKED_INTO)?;
    if links.is_empty() {
        return Ok(Vec::new());
    }
    let refs: Vec<&str> = links.iter().map(|(id, _)| id.as_str()).collect();
    let mut scope = InTxn {
        tx: &mut *rec.tx,
        n: 0,
    };
    let ended = rules::ended(&mut scope, &refs).map_err(|e| {
        Stop::Write(WriteError::Refused {
            detail: e.to_string(),
        })
    })?;
    Ok(links
        .into_iter()
        .filter(|(id, _)| !ended.contains(id))
        .map(|(_, to)| to)
        .collect())
}

/// `cv.topics_of(tid, conversation)`.
fn topics_of_in(
    rec: &mut Rec<'_, '_>,
    tid: &str,
    conversation: Option<&str>,
) -> R<Vec<String>> {
    let links = links_from(rec, tid, ABOUT_TOPIC)?;
    if links.is_empty() {
        return Ok(Vec::new());
    }
    let refs: Vec<&str> = links.iter().map(|(id, _)| id.as_str()).collect();
    let mut scope = InTxn {
        tx: &mut *rec.tx,
        n: 0,
    };
    let ended = rules::ended(&mut scope, &refs).map_err(|e| {
        Stop::Write(WriteError::Refused {
            detail: e.to_string(),
        })
    })?;
    let mut out = Vec::new();
    for (id, topic) in links {
        if ended.contains(&id) {
            continue;
        }
        if let Some(wanted) = conversation {
            if conversation_of_topic(rec, &topic)?.as_deref() != Some(wanted) {
                continue;
            }
        }
        out.push(topic);
    }
    Ok(out)
}

/// `cv.filings_of(tid)`.
fn filings_of(rec: &mut Rec<'_, '_>, tid: &str) -> R<Vec<Py>> {
    let rows = read_filing_links(rec, tid)?;
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<Id> = rows.iter().map(|r| Id(r.id.clone())).collect();
    let mut scope = InTxn {
        tx: &mut *rec.tx,
        n: 0,
    };
    let standing = rules::standing_many(&mut scope, &ids, None).map_err(|e| {
        Stop::Write(WriteError::Refused {
            detail: e.to_string(),
        })
    })?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let mut ended = Py::None;
        if let Some(st) = standing.get(&Id(row.id.clone())) {
            for sb in &st.superseded_by {
                if let Some(del_row) = entry_row(rec, &sb.0)?
                    && del_row.is_deletion()
                {
                    let because = del_row.body.get("reason").cloned().unwrap_or(Py::None);
                    ended = dict([
                        ("record", Py::str(&sb.0)),
                        ("at", Py::Float(del_row.recorded_at)),
                        ("by", Py::opt_str(del_row.attributed_to.as_deref())),
                        ("because", because),
                    ]);
                    break;
                }
            }
        }
        out.push(dict([
            ("link", Py::str(&row.id)),
            ("relation", Py::str(&row.relation)),
            ("to", Py::str(&row.to)),
            ("at", Py::Float(row.recorded_at)),
            ("by", Py::opt_str(row.attributed_to.as_deref())),
            ("ended", ended),
        ]));
    }
    Ok(out)
}

fn assign_topic(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    tid: &str,
    topic: &str,
    by: &str,
) -> R<Result<(String, bool, String), Decision>> {
    rec.tx.ensure_writable(&[tid, topic])?;
    let Some(theirs) = conversation_of_topic(rec, topic)? else {
        return Ok(Err(value_error("no such topic")));
    };
    let mine = conversation_of(rec, tid)?;
    if mine.as_deref() != Some(theirs.as_str())
        && !linked_into_now(rec, tid)?.iter().any(|c| c == &theirs)
    {
        return Ok(Err(value_error(
            "that contribution is in a different conversation from that topic",
        )));
    }
    if let Some(already) = current_filing(rec, tid, topic)? {
        return Ok(Ok((already, true, theirs)));
    }
    let filing_id = append_link(
        rec,
        world,
        tid,
        topic,
        ABOUT_TOPIC,
        "about this topic",
        by,
        Some(UNATTRIBUTED),
    )?;
    Ok(Ok((filing_id, false, theirs)))
}

fn end_one_filing(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    tid: &str,
    topic: &str,
    by: &str,
    because: Option<&str>,
) -> R<Result<Option<Py>, Decision>> {
    let Some(conversation) = conversation_of_topic(rec, topic)? else {
        return Ok(Err(value_error("no such topic")));
    };
    let Some(fid) = current_filing(rec, tid, topic)? else {
        return Ok(Ok(None));
    };
    let reason = because.unwrap_or("un-filed");
    let record = append_entry(
        rec,
        world,
        DELETION,
        dict([("reason", Py::str(reason))]),
        by,
        Some(UNATTRIBUTED),
        None,
    )?;
    let sup = append_link(
        rec,
        world,
        &record,
        &fid,
        SUPERSEDES,
        reason,
        by,
        Some(UNATTRIBUTED),
    )?;
    let act_id = append_act(
        rec,
        world,
        by,
        "turn-unfiled",
        Some(&conversation),
        Some(tid),
        because,
        None,
        vec![Py::str(topic), Py::str(&fid)],
        Some(dict([
            ("filing", Py::str(&fid)),
            ("ends", Py::str(&fid)),
            ("deletion", Py::str(&record)),
            ("link", Py::str(&sup)),
        ])),
    )?;
    Ok(Ok(Some(dict([
        ("ends", Py::str(&fid)),
        ("deletion", Py::str(&record)),
        ("link", Py::str(&sup)),
        ("act", Py::str(&act_id)),
    ]))))
}

fn optional_str_field<'a>(body: &'a Json, key: &str) -> R<Option<&'a str>> {
    match body.get(key) {
        None | Some(Json::Null) => Ok(None),
        Some(Json::String(s)) => Ok(Some(py_strip(s))),
        Some(_) => fwd("non-string field in filing"),
    }
}

fn file_topics(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    tid: &str,
    body: &Json,
) -> R<Decision> {
    if the_post(rec, tid)?.is_none() {
        return Ok(not_a_post(tid));
    }
    if let Some(refusal) = inert_refusal(rec, &[Some(tid)])? {
        return Ok(refused_dict(refusal));
    }
    let by = optional_str_field(body, "by")?.unwrap_or("");
    if by.is_empty() {
        return Ok(refused_dict(dict([(
            "error",
            Py::str("a filing needs `by`: who filed it"),
        )])));
    }
    let topic_arg = optional_str_field(body, "topic")?.filter(|s| !s.is_empty());
    let name_arg = optional_str_field(body, "name")?.filter(|s| !s.is_empty());
    if topic_arg.is_some() == name_arg.is_some() {
        return Ok(refused_dict(dict([(
            "error",
            Py::str("give exactly one of `topic` (an existing Topic's id) or `name` (a new Topic)"),
        )])));
    }
    let Some(conversation) = conversation_of(rec, tid)? else {
        return Ok(value_error("that is not a Turn in any conversation"));
    };
    let (topic, created_topic) = if let Some(name) = name_arg {
        rec.tx.ensure_writable(&[conversation.as_str()])?;
        let new_topic = append_entry(
            rec,
            world,
            TOPIC,
            dict([("name", Py::str(name)), ("about", Py::str(""))]),
            by,
            Some(UNATTRIBUTED),
            None,
        )?;
        append_link(
            rec,
            world,
            &new_topic,
            &new_topic,
            ESTABLISHES,
            "created directly",
            by,
            Some(UNATTRIBUTED),
        )?;
        append_link(
            rec,
            world,
            &new_topic,
            &conversation,
            TOPIC_OF,
            "organises this conversation",
            by,
            Some(UNATTRIBUTED),
        )?;
        (new_topic, true)
    } else {
        (topic_arg.unwrap().to_owned(), false)
    };
    let (filing_id, already_filed, topic_conv) = match assign_topic(rec, world, tid, &topic, by)? {
        Ok(triple) => triple,
        Err(decision) => return Ok(decision),
    };
    if !already_filed {
        append_act(
            rec,
            world,
            by,
            "turn-filed",
            Some(&topic_conv),
            Some(tid),
            None,
            None,
            vec![Py::str(&topic), Py::str(&filing_id)],
            Some(dict([("filing", Py::str(&filing_id))])),
        )?;
    }
    rec.forget();
    let topics: Vec<Py> = topics_of_in(rec, tid, Some(&topic_conv))?
        .into_iter()
        .map(Py::Str)
        .collect();
    let filings = filings_of(rec, tid)?;
    Ok(Decision::Done(Done {
        body: dict([
            ("turn", Py::str(tid)),
            ("topic", Py::str(&topic)),
            ("filing", Py::str(&filing_id)),
            ("created_topic", Py::Bool(created_topic)),
            ("already_filed", Py::Bool(already_filed)),
            ("topics", Py::List(topics)),
            ("filings", Py::List(filings)),
            ("post", Py::str(tid)),
        ]),
        dispatch: Vec::new(),
    }))
}

fn unfile_topic(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    tid: &str,
    body: &Json,
) -> R<Decision> {
    if the_post(rec, tid)?.is_none() {
        return Ok(not_a_post(tid));
    }
    let by = optional_str_field(body, "by")?.unwrap_or("");
    let topic = optional_str_field(body, "topic")?.unwrap_or("");
    if by.is_empty() || topic.is_empty() {
        return Ok(refused_dict(dict([(
            "error",
            Py::str("an un-filing needs `by` and `topic`"),
        )])));
    }
    let because = match body.get("because") {
        None | Some(Json::Null) => None,
        Some(Json::String(s)) if !s.is_empty() => Some(s.as_str()),
        Some(Json::String(_)) => None,
        Some(_) => return fwd("non-string because on unfile"),
    };
    let ended = match end_one_filing(rec, world, tid, topic, by, because)? {
        Ok(ended) => ended,
        Err(decision) => return Ok(decision),
    };
    rec.forget();
    let home = conversation_of(rec, tid)?;
    let topics: Vec<Py> = topics_of_in(rec, tid, home.as_deref())?
        .into_iter()
        .map(Py::Str)
        .collect();
    let filings = filings_of(rec, tid)?;
    let was_filed = ended.is_some();
    Ok(Decision::Done(Done {
        body: dict([
            ("turn", Py::str(tid)),
            ("topic", Py::str(topic)),
            ("unfiled", ended.unwrap_or(Py::None)),
            ("was_filed", Py::Bool(was_filed)),
            ("topics", Py::List(topics)),
            ("filings", Py::List(filings)),
            ("post", Py::str(tid)),
        ]),
        dispatch: Vec::new(),
    }))
}

fn move_topic(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    tid: &str,
    body: &Json,
) -> R<Decision> {
    if the_post(rec, tid)?.is_none() {
        return Ok(not_a_post(tid));
    }
    if let Some(refusal) = inert_refusal(rec, &[Some(tid)])? {
        return Ok(refused_dict(refusal));
    }
    let by = optional_str_field(body, "by")?.unwrap_or("");
    let topic = optional_str_field(body, "topic")?.unwrap_or("");
    if by.is_empty() || topic.is_empty() {
        return Ok(refused_dict(dict([(
            "error",
            Py::str("a move needs `by` and `topic`"),
        )])));
    }
    let Some(conversation) = conversation_of_topic(rec, topic)? else {
        return Ok(value_error("no such topic"));
    };
    let current_topics = topics_of_in(rec, tid, Some(&conversation))?;
    let mut unfiled = Vec::new();
    for t in current_topics {
        if t != topic {
            match end_one_filing(rec, world, tid, &t, by, Some("moved"))? {
                Ok(Some(u)) => unfiled.push(u),
                Ok(None) => {}
                Err(decision) => return Ok(decision),
            }
        }
    }
    rec.forget();
    let (filing_id, already_filed, _) = match assign_topic(rec, world, tid, topic, by)? {
        Ok(triple) => triple,
        Err(decision) => return Ok(decision),
    };
    if !already_filed {
        append_act(
            rec,
            world,
            by,
            "turn-filed",
            Some(&conversation),
            Some(tid),
            None,
            None,
            vec![Py::str(topic), Py::str(&filing_id)],
            Some(dict([("filing", Py::str(&filing_id))])),
        )?;
    }
    rec.forget();
    let topics: Vec<Py> = topics_of_in(rec, tid, Some(&conversation))?
        .into_iter()
        .map(Py::Str)
        .collect();
    let filings = filings_of(rec, tid)?;
    Ok(Decision::Done(Done {
        body: dict([
            ("turn", Py::str(tid)),
            ("topic", Py::str(topic)),
            ("filing", Py::str(&filing_id)),
            ("already_filed", Py::Bool(already_filed)),
            ("unfiled", Py::List(unfiled)),
            ("topics", Py::List(topics)),
            ("filings", Py::List(filings)),
            ("post", Py::str(tid)),
        ]),
        dispatch: Vec::new(),
    }))
}

// -- anchored acts (`reactions`, `deep-dives`, `comments`) ---------------------------------------

fn utf16_to_codepoint(text: &str, offset: i64) -> Result<usize, String> {
    if offset < 0 {
        return Err("a UTF-16 offset is not negative".into());
    }
    let offset = offset as usize;
    let mut units = 0;
    for (i, ch) in text.chars().enumerate() {
        if units == offset {
            return Ok(i);
        }
        units += ch.len_utf16();
        if units > offset {
            return Err(format!(
                "UTF-16 offset {offset} falls inside a surrogate pair (code point {i})"
            ));
        }
    }
    if units == offset {
        return Ok(text.chars().count());
    }
    Err(format!("UTF-16 offset {offset} is past the end of the text"))
}

fn codepoint_to_utf16(text: &str, offset: usize) -> usize {
    text.chars().take(offset).map(|c| c.len_utf16()).sum()
}

fn check_grapheme_boundaries(text: &str, start: usize, end: usize) -> Result<(), usize> {
    let chars: Vec<char> = text.chars().collect();
    for edge in [start, end] {
        if edge > 0 && edge < chars.len() {
            let prev = chars[edge - 1];
            let next = chars[edge];
            if prev == '\r' && next == '\n' {
                return Err(edge);
            }
            if unicode_normalization::char::is_combining_mark(next) {
                return Err(edge);
            }
            if prev == '\u{200D}' || next == '\u{200D}' {
                return Err(edge);
            }
            if ('\u{1F3FB}'..='\u{1F3FF}').contains(&next)
                || ('\u{FE00}'..='\u{FE0F}').contains(&next)
                || ('\u{E0100}'..='\u{E01EF}').contains(&next)
            {
                return Err(edge);
            }
            if ('\u{1F1E6}'..='\u{1F1FF}').contains(&next) {
                let ri_before = chars[..edge]
                    .iter()
                    .rev()
                    .take_while(|&&c| ('\u{1F1E6}'..='\u{1F1FF}').contains(&c))
                    .count();
                if ri_before % 2 == 1 {
                    return Err(edge);
                }
            }
        }
    }
    Ok(())
}

fn py_dict_eq(a: &Py, b: &Py) -> bool {
    match (a, b) {
        (Py::Dict(da), Py::Dict(db)) => {
            da.len() == db.len()
                && da
                    .iter()
                    .all(|(k, v)| b.get(k).is_some_and(|bv| py_dict_eq(v, bv)))
        }
        (Py::List(la), Py::List(lb)) => {
            la.len() == lb.len() && la.iter().zip(lb).all(|(x, y)| py_dict_eq(x, y))
        }
        _ => a == b,
    }
}

struct PlaceRequest {
    version: String,
    typ: &'static str,
    part: Option<Py>,
    start: Option<Py>,
    end: Option<Py>,
    unit: Option<Py>,
    expected_excerpt: Option<Py>,
}

/// `commands._place(st, tid, post, body)`.
fn place_of(rec: &mut Rec<'_, '_>, tid: &str, body: &Json) -> R<Result<PlaceRequest, Decision>> {
    let version = match body.get("version") {
        None | Some(Json::Null) => rec
            .presented(tid)?
            .map(|n| n.current)
            .unwrap_or_else(|| tid.to_owned()),
        Some(Json::String(v)) if !py_strip(v).is_empty() => {
            if let Some(line) = line_of(rec, v)?
                && line.root != tid
            {
                return Ok(Err(bad_request(format!("{v} is not a version of {tid}"))));
            }
            v.clone()
        }
        _ => {
            return Ok(Err(bad_request(
                "\"version\" is the id of the version acted on",
            )));
        }
    };
    match body.get("passage") {
        None | Some(Json::Null) => Ok(Ok(PlaceRequest {
            version,
            typ: "version",
            part: None,
            start: None,
            end: None,
            unit: None,
            expected_excerpt: None,
        })),
        Some(Json::Object(passage)) => Ok(Ok(PlaceRequest {
            version,
            typ: "text-range",
            part: passage.get("part").and_then(json_py),
            start: passage.get("start").and_then(json_py),
            end: passage.get("end").and_then(json_py),
            unit: passage.get("unit").and_then(json_py),
            expected_excerpt: passage.get("expected_excerpt").and_then(json_py),
        })),
        _ => Ok(Err(bad_request(
            "\"passage\" is {part, start, end, unit, expected_excerpt}",
        ))),
    }
}

fn require_one(rec: &mut Rec<'_, '_>, eid: &str, kind: &str, what: &str) -> R<Result<Row, Py>> {
    let Some(row) = entry_row(rec, eid)? else {
        return Ok(Err(dict([
            ("error", Py::str(format!("the record holds no such {what}"))),
            ("ref", Py::str(eid)),
        ])));
    };
    if !row.is_node() {
        return Ok(Err(dict([
            ("error", Py::str(format!("the record holds no such {what}"))),
            ("ref", Py::str(eid)),
        ])));
    }
    if row.def_name.as_deref() != Some(kind) {
        let article = if kind.starts_with(['a', 'e', 'i', 'o', 'u']) {
            "an"
        } else {
            "a"
        };
        return Ok(Err(dict([
            ("error", Py::str(format!("{eid} is not {article} {kind}"))),
            ("ref", Py::str(eid)),
            ("kind", Py::opt_str(row.def_name.as_deref())),
        ])));
    }
    Ok(Ok(row))
}

/// `anchors.create_anchor(cv, request, by=by, written_by=wrote)` inside `_anchored` (no op key on
/// the anchor step itself).
fn find_or_create_anchor(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    place: &PlaceRequest,
    by: &str,
) -> R<Result<(String, Py), Py>> {
    if let Err(refusal) = require_one(rec, by, PARTICIPANT, "participant")? {
        return Ok(Err(refusal));
    }
    let vid = place.version.as_str();
    let ver = match require_one(rec, vid, CONTRIBUTION, "Turn version")? {
        Ok(ver) => ver,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let root = line_of(rec, vid)?
        .map(|l| l.root)
        .unwrap_or_else(|| vid.to_owned());
    if let Some(refusal) = inert_refusal(rec, &[Some(&root), Some(vid)])? {
        return Ok(Err(refusal));
    }
    let (sel, excerpt_val, utf16_val, raw_excerpt) = if place.typ == "version" {
        (
            dict([("type", Py::str("version")), ("version", Py::str(vid))]),
            Py::None,
            None,
            None,
        )
    } else {
        let parts = match ver.body.get("parts") {
            Some(Py::List(p)) => p.as_slice(),
            _ => &[][..],
        };
        let part_raw = place.part.clone().unwrap_or(Py::None);
        let part_idx = match &part_raw {
            Py::Int(i) => i.parse::<i64>().ok(),
            _ => None,
        };
        let Some(p) = part_idx.filter(|&p| p >= 0 && (p as usize) < parts.len()) else {
            return Ok(Err(dict([
                ("error", Py::str("that version has no such part")),
                ("part", part_raw),
                ("parts", Py::int(parts.len())),
            ])));
        };
        let part_obj = &parts[p as usize];
        let part_type = part_obj.get("type").cloned().unwrap_or(Py::None);
        if part_type.as_str() != Some("text") {
            return Ok(Err(dict([
                (
                    "error",
                    Py::str("only a text part can be anchored by range in this slice"),
                ),
                ("part", Py::int(p)),
                ("part_type", part_type),
            ])));
        }
        let text = part_obj.get("text").and_then(Py::as_str).unwrap_or("");
        let start_num = match &place.start {
            Some(Py::Int(i)) => i.parse::<i64>().ok(),
            _ => None,
        };
        let end_num = match &place.end {
            Some(Py::Int(i)) => i.parse::<i64>().ok(),
            _ => None,
        };
        let (Some(start_raw), Some(end_raw)) = (start_num, end_num) else {
            return Ok(Err(dict([("error", Py::str("start and end are integers"))])));
        };
        let unit_raw = place.unit.clone().unwrap_or(Py::None);
        let Some(unit) = unit_raw
            .as_str()
            .filter(|&u| u == "codepoint" || u == "utf16")
        else {
            return Ok(Err(dict([
                (
                    "error",
                    Py::str("unit is 'codepoint', or 'utf16' as a browser counts"),
                ),
                ("unit", unit_raw),
            ])));
        };
        let (start_cp, end_cp) = if unit == "utf16" {
            let s = match utf16_to_codepoint(text, start_raw) {
                Ok(s) => s as i64,
                Err(e) => return Ok(Err(dict([("error", Py::str(e))]))),
            };
            let e = match utf16_to_codepoint(text, end_raw) {
                Ok(e) => e as i64,
                Err(e) => return Ok(Err(dict([("error", Py::str(e))]))),
            };
            (s, e)
        } else {
            (start_raw, end_raw)
        };
        let total_chars = text.chars().count();
        if start_cp < 0 || start_cp >= end_cp || (end_cp as usize) > total_chars {
            return Ok(Err(dict([
                (
                    "error",
                    Py::str(
                        "the range is not inside this one text part (a range is non-empty and may not cross parts)",
                    ),
                ),
                ("start", Py::int(start_cp)),
                ("end", Py::int(end_cp)),
                ("length", Py::int(total_chars)),
            ])));
        }
        let (start, end) = (start_cp as usize, end_cp as usize);
        if let Err(edge) = check_grapheme_boundaries(text, start, end) {
            return Ok(Err(dict([
                (
                    "error",
                    Py::str("the range edge splits a user-perceived character"),
                ),
                ("at", Py::int(edge)),
                ("unicode", Py::str("17.0.0")),
            ])));
        }
        let excerpt: String = text.chars().skip(start).take(end - start).collect();
        let expected = place.expected_excerpt.clone().unwrap_or(Py::None);
        if expected.as_str() != Some(excerpt.as_str()) {
            return Ok(Err(dict([
                (
                    "error",
                    Py::str(
                        "the excerpt you saw does not match the stored text at that range; nothing was anchored",
                    ),
                ),
                ("expected", expected),
            ])));
        }
        let u_start = codepoint_to_utf16(text, start);
        let u_end = codepoint_to_utf16(text, end);
        (
            dict([
                ("type", Py::str("text-range")),
                ("version", Py::str(vid)),
                ("part", Py::int(p)),
                ("start", Py::int(start)),
                ("end", Py::int(end)),
                ("unit", Py::str("codepoint")),
            ]),
            Py::str(&excerpt),
            Some(dict([
                ("start", Py::int(u_start)),
                ("end", Py::int(u_end)),
            ])),
            Some(excerpt),
        )
    };
    let conv = conversation_of(rec, &root)?;
    let mut existing = None;
    for (_, from_aid) in rec.links_to(&root, ANCHORS_IN)? {
        if let Some(aid) = from_aid
            && let Some(a_row) = entry_row(rec, &aid)?
            && a_row
                .body
                .get("selector")
                .is_some_and(|s| py_dict_eq(s, &sel))
        {
            existing = Some((aid, a_row));
            break;
        }
    }
    let (aid, created, aid_by, aid_at) = match existing {
        Some((aid, row)) => (
            aid,
            false,
            row.attributed_to.unwrap_or_else(|| by.to_owned()),
            row.recorded_at,
        ),
        None => {
            let aid = append_entry(
                rec,
                world,
                ANCHOR,
                dict([("selector", sel.clone())]),
                by,
                Some(UNATTRIBUTED),
                None,
            )?;
            append_link(
                rec,
                world,
                &aid,
                &root,
                ANCHORS_IN,
                "anchored",
                by,
                Some(UNATTRIBUTED),
            )?;
            append_act(
                rec,
                world,
                by,
                "anchor-created",
                conv.as_deref(),
                Some(&root),
                None,
                None,
                vec![Py::str(&aid), Py::str(vid)],
                None,
            )?;
            (aid, true, by.to_owned(), world.now)
        }
    };
    let root_entry = entry_row(rec, &root)?;
    let author_val = root_entry
        .and_then(|e| e.attributed_to)
        .map_or(Py::None, Py::Str);
    let now_root = rec.presented(&root)?;
    let current_version = now_root
        .as_ref()
        .map(|n| n.current.clone())
        .unwrap_or_else(|| root.clone());
    let version_is_current = current_version == vid;
    let mut view = dict([
        ("anchor", Py::str(&aid)),
        ("created", Py::Bool(created)),
        ("turn", Py::str(&root)),
        ("conversation", Py::opt_str(conv.as_deref())),
        ("selector", sel),
        ("by", Py::str(&aid_by)),
        ("at", Py::Float(aid_at)),
        ("author", author_val),
        ("deleted", Py::Bool(false)),
        ("version_is_current", Py::Bool(version_is_current)),
        ("current_version", Py::str(&current_version)),
        ("excerpt", excerpt_val),
    ]);
    if let Some(u) = utf16_val {
        view.set("utf16", u);
    }
    if let Some(excerpt) = raw_excerpt
        && !version_is_current
        && let Some(now) = now_root
    {
        let mut words = String::new();
        if let Some(Py::List(parts)) = now.body.get("parts") {
            for p in parts {
                if p.get("type").and_then(Py::as_str) == Some("text")
                    && let Some(t) = p.get("text").and_then(Py::as_str)
                {
                    words.push_str(t);
                }
            }
        }
        view.set(
            "likeness_in_current",
            dict([
                ("occurrences", Py::int(words.matches(&excerpt).count())),
                ("is_identity", Py::Bool(false)),
            ]),
        );
    }
    Ok(Ok((aid, view)))
}

fn finish_anchored(tid: &str, aid: &str, view: Py, mut out: Py) -> Decision {
    if out.get("post").is_none() {
        let mut items = vec![("post".to_owned(), Py::str(tid))];
        if let Py::Dict(existing) = out {
            for (k, v) in existing {
                if k != "post" {
                    items.push((k, v));
                }
            }
        }
        out = Py::Dict(items);
    }
    out.set("on", Py::str(tid));
    out.set("anchor", Py::str(aid));
    out.set("anchor_view", view);
    Decision::Done(Done {
        body: out,
        dispatch: Vec::new(),
    })
}

fn react_post(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    tid: &str,
    body: &Json,
) -> R<Decision> {
    if the_post(rec, tid)?.is_none() {
        return Ok(not_a_post(tid));
    }
    let by = match attributed(rec, body, "author")? {
        Ok(by) => by,
        Err(refusal) => return Ok(refused_dict(refusal)),
    };
    let place = match place_of(rec, tid, body)? {
        Ok(place) => place,
        Err(bad) => return Ok(bad),
    };
    let (aid, view) = match find_or_create_anchor(rec, world, &place, &by)? {
        Ok(pair) => pair,
        Err(refusal) => return Ok(refused_dict(refusal)),
    };
    let request = dict([
        ("route", Py::str("react")),
        ("anchor", Py::str(&aid)),
        (
            "token",
            body.get("token").and_then(json_py).unwrap_or(Py::None),
        ),
        (
            "changes",
            body.get("changes").and_then(json_py).unwrap_or(Py::None),
        ),
        (
            "because",
            body.get("because").and_then(json_py).unwrap_or(Py::None),
        ),
    ]);
    match prior_outcome(rec, &by, body.get("op"), &request)? {
        Some(Ok(replayed)) => return Ok(finish_anchored(tid, &aid, view, replayed)),
        Some(Err(refusal)) => return Ok(refused_dict(refusal)),
        None => {}
    }
    let token = match body.get("token").and_then(Json::as_str) {
        Some(t) if !py_strip(t).is_empty() => py_strip(t),
        _ => {
            return Ok(refused_dict(dict([(
                "error",
                Py::str("a reaction carries the token its actor chose"),
            )])));
        }
    };
    if token.chars().count() > 32 || token.contains('\n') {
        return Ok(refused_dict(dict([(
            "error",
            Py::str(
                "a reaction is a token of at most 32 characters on one line; to say something, reply",
            ),
        )])));
    }
    let changes = match body.get("changes") {
        None | Some(Json::Null) => None,
        Some(Json::String(s)) if s.is_empty() => None,
        Some(Json::String(s)) => Some(s.as_str()),
        Some(_) => return fwd("non-string changes in react"),
    };
    if let Some(ch) = changes {
        let old = match require_one(rec, ch, REACTION, "reaction")? {
            Ok(old) => old,
            Err(refusal) => return Ok(refused_dict(refusal)),
        };
        if old.body.get("about").and_then(Py::as_str) != Some(aid.as_str()) {
            return Ok(refused_dict(dict([
                (
                    "error",
                    Py::str("a change names an earlier reaction on THIS anchor"),
                ),
                ("changes", Py::str(ch)),
            ])));
        }
        if !links_from(rec, ch, REACTS_TO)?
            .iter()
            .any(|(_, to)| to == &aid)
        {
            return Ok(refused_dict(dict([
                (
                    "error",
                    Py::str(
                        "a change names an earlier reaction made on THIS anchor; that entry is material of the reaction Kind that reacts to nothing (a generic revision or entry), not a reaction occurrence",
                    ),
                ),
                ("changes", Py::str(ch)),
            ])));
        }
        if old.attributed_to.as_deref() != Some(by.as_str()) {
            return Ok(refused_dict(dict([
                (
                    "error",
                    Py::str("only the actor who reacted can change that reaction"),
                ),
                ("changes", Py::str(ch)),
            ])));
        }
        let line = own_line(rec, ch, &by)?;
        if line.changed_to.is_some() || line.withdrawal.is_some() {
            let mut err = dict([
                (
                    "error",
                    Py::str("that reaction was already changed or withdrawn; change the current one"),
                ),
                ("changes", Py::str(ch)),
            ]);
            if line.withdrawal.is_none() {
                err.set("current", Py::str(&line.head));
            }
            return Ok(refused_dict(err));
        }
        if let Some((del_id, _, del_by)) = deletion_of(rec, ch)? {
            let who = match del_by.as_deref() {
                Some(actor) => crate::contribute::alias(rec, actor)?,
                None => String::new(),
            };
            return Ok(refused_dict(dict([
                (
                    "error",
                    Py::str(format!(
                        "that reaction was deleted by {who}; a deleted reaction is not changed. React again instead"
                    )),
                ),
                ("changes", Py::str(ch)),
                ("deletion", Py::str(&del_id)),
            ])));
        }
    }
    let because = match body.get("because") {
        None | Some(Json::Null) => None,
        Some(Json::String(s)) if !s.is_empty() => Some(s.as_str()),
        Some(Json::String(_)) => None,
        Some(_) => return fwd("non-string because in react"),
    };
    let conv = conversation_of(rec, tid)?;
    let rid = append_entry(
        rec,
        world,
        REACTION,
        dict([("about", Py::str(&aid)), ("token", Py::str(token))]),
        &by,
        Some(UNATTRIBUTED),
        None,
    )?;
    append_link(
        rec,
        world,
        &rid,
        &aid,
        REACTS_TO,
        "reacted",
        &by,
        Some(UNATTRIBUTED),
    )?;
    if let Some(ch) = changes {
        append_link(
            rec,
            world,
            &rid,
            ch,
            SUPERSEDES,
            because.unwrap_or("changed reaction"),
            &by,
            Some(UNATTRIBUTED),
        )?;
    }
    let mut about = vec![Py::str(&rid), Py::str(&aid)];
    if let Some(ch) = changes {
        about.push(Py::str(ch));
    }
    append_act(
        rec,
        world,
        &by,
        if changes.is_some() {
            "reaction-changed"
        } else {
            "reaction-recorded"
        },
        conv.as_deref(),
        Some(tid),
        because,
        None,
        about,
        None,
    )?;
    let mut out = dict([
        ("reaction", Py::str(&rid)),
        ("anchor", Py::str(&aid)),
        ("token", Py::str(token)),
    ]);
    if let Some(ch) = changes {
        out.set("changes", Py::str(ch));
    }
    if let Some(op) = body
        .get("op")
        .and_then(Json::as_str)
        .filter(|s| !s.is_empty())
    {
        record_keyed_outcome(rec, world, &by, op, &request, &out, None)?;
    }
    Ok(finish_anchored(tid, &aid, view, out))
}

fn deep_dive_post(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    tid: &str,
    body: &Json,
) -> R<Decision> {
    if the_post(rec, tid)?.is_none() {
        return Ok(not_a_post(tid));
    }
    let by = match attributed(rec, body, "author")? {
        Ok(by) => by,
        Err(refusal) => return Ok(refused_dict(refusal)),
    };
    let place = match place_of(rec, tid, body)? {
        Ok(place) => place,
        Err(bad) => return Ok(bad),
    };
    let (aid, view) = match find_or_create_anchor(rec, world, &place, &by)? {
        Ok(pair) => pair,
        Err(refusal) => return Ok(refused_dict(refusal)),
    };
    let request = dict([
        ("route", Py::str("deep-dive")),
        ("anchor", Py::str(&aid)),
        ("why", body.get("why").and_then(json_py).unwrap_or(Py::None)),
        (
            "name",
            body.get("name").and_then(json_py).unwrap_or(Py::None),
        ),
    ]);
    match prior_outcome(rec, &by, body.get("op"), &request)? {
        Some(Ok(replayed)) => return Ok(finish_anchored(tid, &aid, view, replayed)),
        Some(Err(refusal)) => return Ok(refused_dict(refusal)),
        None => {}
    }
    let why = match body.get("why") {
        None | Some(Json::Null) => "",
        Some(Json::String(s)) => py_strip(s),
        Some(_) => return fwd("non-string why in deep_dive"),
    };
    if why.is_empty() {
        return Ok(refused_dict(dict([(
            "error",
            Py::str("a deep dive says why separate exploration is being opened"),
        )])));
    }
    let custom_name = match body.get("name") {
        None | Some(Json::Null) => None,
        Some(Json::String(s)) => {
            let trimmed = py_strip(s);
            (!trimmed.is_empty()).then_some(trimmed)
        }
        Some(_) => return fwd("non-string name in deep_dive"),
    };
    let name = match custom_name {
        Some(n) => n.to_owned(),
        None => {
            let count = why.chars().count();
            if count <= 60 {
                format!("Deep dive: {why}")
            } else {
                let prefix: String = why.chars().take(59).collect();
                format!("Deep dive: {prefix}\u{2026}")
            }
        }
    };
    let parent = conversation_of(rec, tid)?;
    let child = append_entry(
        rec,
        world,
        CONVERSATION,
        dict([("name", Py::str(&name)), ("about", Py::str(why))]),
        &by,
        Some(UNATTRIBUTED),
        Some("human"),
    )?;
    append_link(
        rec,
        world,
        &child,
        &child,
        ESTABLISHES,
        "created directly",
        &by,
        Some(UNATTRIBUTED),
    )?;
    append_link(
        rec,
        world,
        &by,
        &child,
        PARTICIPATES_IN,
        "takes part",
        &by,
        Some(UNATTRIBUTED),
    )?;
    append_link(
        rec,
        world,
        &child,
        &aid,
        OPENED_FROM,
        why,
        &by,
        Some(UNATTRIBUTED),
    )?;
    let opening = append_entry(
        rec,
        world,
        CONTRIBUTION,
        dict([
            (
                "parts",
                Py::List(vec![
                    dict([("type", Py::str("anchor")), ("ref", Py::str(&aid))]),
                    dict([("type", Py::str("text")), ("text", Py::str(why))]),
                ]),
            ),
            ("addressed_to", Py::List(Vec::new())),
        ]),
        &by,
        Some(UNATTRIBUTED),
        None,
    )?;
    append_link(
        rec,
        world,
        &opening,
        &child,
        IN_CONVERSATION,
        "said here",
        &by,
        Some(UNATTRIBUTED),
    )?;
    let parent_py = Py::opt_str(parent.as_deref());
    append_act(
        rec,
        world,
        &by,
        "conversation-opened",
        Some(&child),
        Some(&opening),
        Some(why),
        None,
        vec![parent_py.clone(), Py::str(&aid)],
        Some(dict([
            ("opened_from", Py::str(&aid)),
            ("parent", parent_py.clone()),
        ])),
    )?;
    append_act(
        rec,
        world,
        &by,
        "turn-said",
        Some(&child),
        Some(&opening),
        Some("the reason this deep dive was opened"),
        None,
        Vec::new(),
        None,
    )?;
    let out = dict([
        ("conversation", Py::str(&child)),
        ("opening_turn", Py::str(&opening)),
        ("anchor", Py::str(&aid)),
        ("parent", parent_py),
        ("name", Py::str(&name)),
    ]);
    if let Some(op) = body
        .get("op")
        .and_then(Json::as_str)
        .filter(|s| !s.is_empty())
    {
        record_keyed_outcome(rec, world, &by, op, &request, &out, None)?;
    }
    Ok(finish_anchored(tid, &aid, view, out))
}

fn comment_post(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    tid: &str,
    body: &Json,
) -> R<Decision> {
    let text = match body.get("text").and_then(Json::as_str) {
        Some(t) if !py_strip(t).is_empty() => t,
        _ => return Ok(bad_request("a comment says something: \"text\"")),
    };
    let home_conv = conversation_of(rec, tid)?;
    if let Some(ref c) = home_conv
        && agent_post::claimed_by_a_magnet(rec, c)?
    {
        return fwd("comment on a Magnet Conversation");
    }
    if the_post(rec, tid)?.is_none() {
        return Ok(not_a_post(tid));
    }
    let by = match attributed(rec, body, "author")? {
        Ok(by) => by,
        Err(refusal) => return Ok(refused_dict(refusal)),
    };
    let place = match place_of(rec, tid, body)? {
        Ok(place) => place,
        Err(bad) => return Ok(bad),
    };
    let (aid, view) = match find_or_create_anchor(rec, world, &place, &by)? {
        Ok(pair) => pair,
        Err(refusal) => return Ok(refused_dict(refusal)),
    };
    let cid = match body.get("conversation") {
        None | Some(Json::Null) => home_conv.clone().unwrap_or_default(),
        Some(Json::String(s)) if s.is_empty() => home_conv.clone().unwrap_or_default(),
        Some(Json::String(s)) => s.clone(),
        Some(_) => {
            return Ok(bad_request(
                "name the conversation this post is written into: \"conversation\": \"<id>\"",
            ));
        }
    };
    if py_strip(&cid).is_empty() {
        return Ok(bad_request(
            "name the conversation this post is written into: \"conversation\": \"<id>\"",
        ));
    }
    let Some(conv_row) = entry_row(rec, &cid)? else {
        return Ok(Decision::Refused {
            status: 400,
            body: dict([
                (
                    "error",
                    Py::str(format!("{cid} is not a conversation in this record")),
                ),
                ("kind", Py::str("BadRequest")),
                ("conversation", Py::str(&cid)),
            ]),
        });
    };
    if !conv_row.is_kind(CONVERSATION) {
        return Ok(Decision::Refused {
            status: 400,
            body: dict([
                (
                    "error",
                    Py::str(format!("{cid} is not a conversation in this record")),
                ),
                ("kind", Py::str("BadRequest")),
                ("conversation", Py::str(&cid)),
            ]),
        });
    }
    if let Some(conv_line) = line_of(rec, &cid)?
        && conv_line.root != cid
    {
        return Ok(refused_dict(dict([
            (
                "error",
                Py::str(format!(
                    "{cid} is a later version of conversation {} (its name), not a conversation of its own; name {} instead",
                    conv_line.root, conv_line.root
                )),
            ),
            ("conversation", Py::str(&cid)),
            ("version_of", Py::str(&conv_line.root)),
        ])));
    }
    if agent_post::claimed_by_a_magnet(rec, &cid)? {
        return fwd("comment in a Magnet Conversation");
    }
    let parts = vec![
        dict([("type", Py::str("anchor")), ("ref", Py::str(&aid))]),
        dict([("type", Py::str("text")), ("text", Py::str(text))]),
    ];
    let keyed_request = dict([
        ("route", Py::str("turn")),
        ("conversation", Py::str(&cid)),
        ("parts", Py::List(parts.clone())),
        ("text", Py::None),
        ("replies_to", Py::str(tid)),
        ("addressed_to", Py::None),
        ("action", Py::str(RECORD_ONLY)),
        ("dispatch", Py::None),
        ("chose", Py::None),
        ("topics", Py::None),
        ("because", Py::None),
        ("requires", Py::None),
        ("ask_mentis", Py::None),
        ("governed", Py::None),
    ]);
    let operation = match prior_outcome(rec, &by, body.get("op"), &keyed_request)? {
        Some(Ok(replayed)) => replayed,
        Some(Err(refusal)) => return Ok(refused_dict(refusal)),
        None => {
            if home_conv.as_deref() != Some(cid.as_str())
                && !linked_into_now(rec, tid)?.iter().any(|c| c == &cid)
            {
                return Ok(refused_dict(dict([
                    (
                        "error",
                        Py::str(
                            "an anchored reply is said in a Conversation the Turn it answers is in: its own, or one it is included in",
                        ),
                    ),
                    ("anchor_conversation", Py::opt_str(home_conv.as_deref())),
                ])));
            }
            rec.tx.ensure_writable(&[cid.as_str(), tid])?;
            let new_turn = append_entry(
                rec,
                world,
                CONTRIBUTION,
                dict([
                    ("parts", Py::List(parts)),
                    ("addressed_to", Py::List(Vec::new())),
                ]),
                &by,
                Some(UNATTRIBUTED),
                None,
            )?;
            append_link(
                rec,
                world,
                &new_turn,
                &cid,
                IN_CONVERSATION,
                "said here",
                &by,
                Some(UNATTRIBUTED),
            )?;
            append_link(
                rec,
                world,
                &new_turn,
                tid,
                REPLIES_TO,
                "answers",
                &by,
                Some(UNATTRIBUTED),
            )?;
            append_act(
                rec,
                world,
                &by,
                "turn-said",
                Some(&cid),
                Some(&new_turn),
                None,
                None,
                Vec::new(),
                Some(dict([("action", Py::str(RECORD_ONLY))])),
            )?;
            rec.forget();
            let number = agent_post::number_in(rec, &cid, &new_turn)?.unwrap_or(0);
            let op_out = dict([
                ("turn", Py::str(&new_turn)),
                ("number", Py::int(number)),
                ("action", Py::str(RECORD_ONLY)),
                ("dispatched", Py::int(0)),
                ("expectations", Py::List(Vec::new())),
                ("nothing_is_owed", Py::Bool(true)),
            ]);
            if let Some(op) = body
                .get("op")
                .and_then(Json::as_str)
                .filter(|s| !s.is_empty())
            {
                record_keyed_outcome(rec, world, &by, op, &keyed_request, &op_out, Some(&cid))?;
            }
            op_out
        }
    };
    let home_name = agent_post::home_name(rec, &cid)?;
    let posted = dict([
        (
            "post",
            operation.get("turn").cloned().unwrap_or(Py::None),
        ),
        ("home", Py::str(&cid)),
        ("home_name", Py::str(&home_name)),
        (
            "number",
            operation.get("number").cloned().unwrap_or(Py::None),
        ),
        (
            "action",
            operation.get("action").cloned().unwrap_or(Py::None),
        ),
        ("expectations", Py::List(Vec::new())),
        ("dispatched", Py::int(0)),
        (
            "replayed",
            Py::Bool(operation.get("replayed").is_some_and(Py::truthy)),
        ),
        ("operation", operation),
    ]);
    Ok(finish_anchored(tid, &aid, view, posted))
}

// -- addressing (`POST /fluid/api/posts/<id>/address`) -------------------------------------------

fn has_managed_act(rec: &mut Rec<'_, '_>, tid: &str) -> R<bool> {
    let mut found = false;
    rec.tx
        .query(MANAGED_ON_TURN, &[Param::Text(tid)], &mut |_| {
            found = true;
            Ok(Flow::Stop)
        })?;
    Ok(found)
}

/// `cv.addressees_of(turn)`.
fn addressees_of(rec: &mut Rec<'_, '_>, tid: &str, original: &[Py]) -> R<Py> {
    let acts = rec.on_turn(tid)?;
    let mut later = Vec::new();
    let mut all: Vec<Py> = original.to_vec();
    for a in acts {
        if !a.is("turn-addressed") {
            continue;
        }
        let participant = a.about_first()?.cloned().unwrap_or(Py::None);
        if let Some(p_str) = participant.as_str()
            && !all.iter().any(|x| x.as_str() == Some(p_str))
        {
            all.push(Py::str(p_str));
        }
        later.push(dict([
            ("participant", participant),
            ("by", Py::opt_str(a.actor.as_deref())),
            ("at", Py::Float(a.at)),
            ("operational", Py::str(&a.id)),
            ("because", Py::opt_str(a.because.as_deref())),
        ]));
    }
    Ok(dict([
        ("original", Py::List(original.to_vec())),
        ("later", Py::List(later)),
        ("all", Py::List(all)),
    ]))
}

fn address_post(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    tid: &str,
    body: &Json,
) -> R<Decision> {
    let by = match attributed(rec, body, "by")? {
        Ok(by) => by,
        Err(refusal) => return Ok(refused_dict(refusal)),
    };
    let action = match body.get("action") {
        None | Some(Json::Null) => RECORD_ONLY,
        Some(Json::String(s)) if s.is_empty() => RECORD_ONLY,
        Some(Json::String(s)) if s == RECORD_ONLY || s == ASK_PARTICIPANT => s.as_str(),
        _ => {
            return Ok(refused_dict(dict([(
                "error",
                Py::str("address action is record-only or ask-participant"),
            )])));
        }
    };
    let op_val = body.get("op");
    let op_truthy = op_val.is_some_and(|v| match v {
        Json::Null => false,
        Json::Bool(b) => *b,
        Json::String(s) => !s.is_empty(),
        Json::Array(a) => !a.is_empty(),
        Json::Object(o) => !o.is_empty(),
        Json::Number(_) => true,
    });
    if action == ASK_PARTICIPANT && !op_truthy {
        return Ok(refused_dict(dict([(
            "error",
            Py::str("sending an existing turn needs an operation key"),
        )])));
    }
    let request = dict([
        ("route", Py::str("address")),
        ("turn", Py::str(tid)),
        (
            "participant",
            body.get("participant")
                .and_then(json_py)
                .unwrap_or(Py::None),
        ),
        (
            "because",
            body.get("because").and_then(json_py).unwrap_or(Py::None),
        ),
        (
            "action",
            body.get("action").and_then(json_py).unwrap_or(Py::None),
        ),
    ]);
    if op_truthy {
        match prior_outcome(rec, &by, op_val, &request)? {
            Some(Ok(mut replayed)) => {
                replayed.set("post", Py::str(tid));
                return Ok(Decision::Done(Done {
                    body: replayed,
                    dispatch: Vec::new(),
                }));
            }
            Some(Err(refusal)) => return Ok(refused_dict(refusal)),
            None => {}
        }
    }
    if has_managed_act(rec, tid)? {
        return fwd("managed Turn addressing");
    }
    let participant_opt = body.get("participant").and_then(Json::as_str);
    if let Some(refusal) = inert_refusal(rec, &[Some(tid), participant_opt])? {
        return Ok(refused_dict(refusal));
    }
    let cid = conversation_of(rec, tid)?;
    let turn_row = entry_row(rec, tid)?;
    let (Some(cid), Some(turn_row)) = (cid, turn_row.filter(|r| r.is_kind(CONTRIBUTION))) else {
        return Ok(refused_dict(dict([(
            "error",
            Py::str("that is not a turn in a conversation"),
        )])));
    };
    if agent_post::claimed_by_a_magnet(rec, &cid)? {
        return fwd("managed Conversation addressing");
    }
    let Some(participant) = participant_opt else {
        return Ok(refused_dict(dict([(
            "error",
            Py::str("addressing needs a known participant"),
        )])));
    };
    let Some(p_row) = entry_row(rec, participant)? else {
        return Ok(refused_dict(dict([(
            "error",
            Py::str("addressing needs a known participant"),
        )])));
    };
    if !p_row.is_kind(PARTICIPANT) {
        return Ok(refused_dict(dict([(
            "error",
            Py::str("addressing needs a known participant"),
        )])));
    }
    let because = match body.get("because") {
        None | Some(Json::Null) => None,
        Some(Json::String(s)) => Some(s.clone()),
        Some(_) => return fwd("non-string because in address"),
    };
    rec.tx.ensure_writable(&[cid.as_str()])?;
    let act_id = append_act(
        rec,
        world,
        &by,
        "turn-addressed",
        Some(&cid),
        Some(tid),
        because.as_deref(),
        None,
        vec![Py::str(participant)],
        None,
    )?;
    rec.forget();
    let original = match turn_row.body.get("addressed_to") {
        Some(Py::List(list)) => list.clone(),
        _ => Vec::new(),
    };
    let addressees = addressees_of(rec, tid, &original)?;
    let mut out = dict([
        ("operational_act", Py::str(&act_id)),
        ("addressees", addressees),
        ("dispatched", Py::int(0)),
    ]);
    let mut dispatch = Vec::new();
    if action == ASK_PARTICIPANT {
        let Ok(exp) =
            agent_post::owe_addressed(rec, world, &cid, tid, &by, participant, because)?
        else {
            return Ok(Decision::NeedsOffers);
        };
        out.set("dispatched", Py::int(1));
        out.set("expectation", Py::str(&exp));
        dispatch.push(exp);
    }
    if op_truthy
        && let Some(op) = op_val.and_then(Json::as_str)
    {
        record_keyed_outcome(rec, world, &by, op, &request, &out, Some(&cid))?;
    }
    out.set("post", Py::str(tid));
    Ok(Decision::Done(Done {
        body: out,
        dispatch,
    }))
}

pub fn decide(
    rec: &mut Rec<'_, '_>,
    cmd: &Command,
    body: &Json,
    world: &mut World<'_>,
) -> R<Decision> {
    if !body.is_object() {
        return Ok(bad_request("the body is a JSON object"));
    }
    match cmd {
        Command::Edit(tid) => edit_post(rec, world, tid, body),
        Command::Delete(tid) => delete_post(rec, world, tid, body),
        Command::Topics(tid) => file_topics(rec, world, tid, body),
        Command::Unfile(tid) => unfile_topic(rec, world, tid, body),
        Command::Move(tid) => move_topic(rec, world, tid, body),
        Command::Reactions(tid) => react_post(rec, world, tid, body),
        Command::DeepDives(tid) => deep_dive_post(rec, world, tid, body),
        Command::Comments(tid) => comment_post(rec, world, tid, body),
        Command::Address(tid) => address_post(rec, world, tid, body),
        Command::WithdrawReaction(rid) => withdraw_reaction(rec, world, rid, body),
    }
}

pub fn job(
    tx: &mut Txn<'_>,
    cmd: &Command,
    body: &Json,
    world: &mut World<'_>,
) -> Result<Decision, WriteError> {
    let mut rec = Rec::new(tx, world.root);
    match decide(&mut rec, cmd, body, world) {
        Ok(decision) => Ok(decision),
        Err(Stop::Forward(why)) => Ok(Decision::Forward(why)),
        Err(Stop::Write(error)) => Err(error),
    }
}

pub fn run(
    writer: &Writer,
    cmd: Command,
    body: Json,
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
        match job(tx, &cmd, &body, &mut world)? {
            done @ Decision::Done(_) => Ok(done),
            other => {
                *said.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(other);
                Err(WriteError::Refused {
                    detail: "fluid post command: nothing to write".into(),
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

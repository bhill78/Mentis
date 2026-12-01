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

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use mentis_ops::rules;
use mentis_record::pyjson::{self, Py, dict};
use mentis_record::write::opkeys;
use mentis_record::write::{Txn, WriteError, Writer};
use mentis_record::{Flow, Id, Param, Value};
use serde_json::Value as Json;

use crate::agent_post::{self, PRIOR_KEY, World};
use crate::anchors::{self, Clock, Doer, Held, anchor_turn, conversation_of};
use crate::artifacts::{InTxn, R, Rec, Stop, fwd, text_col};
use crate::leases::{Answer, is_py_space};
use crate::mars::NodeOffer;
use crate::turns::{CONTRIBUTION, CONVERSATION, IN_CONVERSATION, SUPERSEDES, links_from};
use crate::versions::{
    self, Row, UNATTRIBUTED, append_act, append_entry, append_link, entry_row, inert_refusal,
    line_of,
};

const KEYED: &str = "operation-keyed";
const DELETION: &str = "deletion";
const TOPIC: &str = "topic";
const REACTION: &str = "reaction";
const PARTICIPANT: &str = "participant";
const ABOUT_TOPIC: &str = "about-topic";
const TOPIC_OF: &str = "topic-of";
const LINKED_INTO: &str = "linked-into";
const REACTS_TO: &str = "reacts-to";
const REPLIES_TO: &str = "replies-to";
const ESTABLISHES: &str = "establishes";
const RECORD_ONLY: &str = "record-only";
const ASK_PARTICIPANT: &str = "ask-participant";

const FILING_LINKS: &str = "SELECT id, link_to, link_relation, body, attributed_to, recorded_at \
    FROM entry WHERE link_from = ?1 AND link_relation IN ('about-topic', 'linked-into') ORDER BY seq";
const MANAGED_ON_TURN: &str = "SELECT 1 FROM operational WHERE turn = ?1 \
    AND act IN ('magnet-context-execution', 'agent-request-routed') LIMIT 1";

pub const STATEMENTS: [&str; 2] = [FILING_LINKS, MANAGED_ON_TURN];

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
            (
                "error",
                Py::str(format!("{tid} is not a post in this record")),
            ),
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

fn done(body: Py) -> Decision {
    Decision::Done(Done {
        body,
        dispatch: Vec::new(),
    })
}

fn conversation_of_topic(rec: &mut Rec<'_, '_>, topic: &str) -> R<Option<String>> {
    Ok(links_from(rec, topic, TOPIC_OF)?
        .into_iter()
        .next()
        .map(|(_, to)| to))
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

// -- edit, delete and withdraw (`versions.edit`, `versions.delete`) ------------------------------

/// `body.get(key)` where Python uses it as optional words: absent, null and "" are none; anything
/// else that isn't text is Python's to say.
fn words<'a>(body: &'a Json, key: &str) -> R<Option<&'a str>> {
    match body.get(key) {
        None | Some(Json::Null) => Ok(None),
        Some(Json::String(s)) => Ok(Some(s.as_str()).filter(|s| !s.is_empty())),
        Some(_) => fwd("a field that isn't text"),
    }
}

fn edit_post(rec: &mut Rec<'_, '_>, world: &mut World<'_>, tid: &str, body: &Json) -> R<Decision> {
    if the_post(rec, tid)?.is_none() {
        return Ok(not_a_post(tid));
    }
    let by = match attributed(rec, body, "attributed_to")? {
        Ok(by) => by,
        Err(refusal) => return Ok(refused_dict(refusal)),
    };
    let because = words(body, "because")?;
    let text = body.get("text").and_then(Json::as_str);
    match versions::edit(rec, world, tid, &by, text, because)? {
        Ok(mut out) => {
            out.set("post", Py::str(tid));
            Ok(done(out))
        }
        Err(refusal) => Ok(refused_dict(refusal)),
    }
}

/// `commands._delete`: who, then why (stripped), then `versions.delete`.
fn delete_as(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    eid: &str,
    body: &Json,
) -> R<Result<Py, Py>> {
    let by = match attributed(rec, body, "attributed_to")? {
        Ok(by) => by,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let because = words(body, "because")?
        .map(py_strip)
        .filter(|s| !s.is_empty());
    versions::delete(rec, world, eid, &by, because)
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
    match delete_as(rec, world, tid, body)? {
        Ok(mut out) => {
            out.set("post", Py::str(tid));
            Ok(done(out))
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
    let about_aid = row
        .body
        .get("about")
        .and_then(Py::as_str)
        .map(str::to_owned);
    let post = match about_aid.as_deref() {
        Some(aid) => anchor_turn(rec, aid)?,
        None => None,
    };
    match delete_as(rec, world, rid, body)? {
        Ok(mut out) => {
            out.set("reaction", Py::str(rid));
            out.set("post", Py::opt_str(post.as_deref()));
            Ok(done(out))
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
    rec.tx
        .query(FILING_LINKS, &[Param::Text(tid)], &mut |row| {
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
fn topics_of_in(rec: &mut Rec<'_, '_>, tid: &str, conversation: Option<&str>) -> R<Vec<String>> {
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

fn move_topic(rec: &mut Rec<'_, '_>, world: &mut World<'_>, tid: &str, body: &Json) -> R<Decision> {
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

/// `commands._place(st, tid, post, body)`: the anchor request a gesture on this post names.
fn place_of(rec: &mut Rec<'_, '_>, tid: &str, body: &Json) -> R<Result<Py, Decision>> {
    let version = match body.get("version") {
        None | Some(Json::Null) => rec
            .presented(tid)?
            .map(|now| now.current)
            .unwrap_or_else(|| tid.to_owned()),
        Some(Json::String(v)) if !py_strip(v).is_empty() => {
            if entry_row(rec, v)?.is_some() && line_of(rec, v)?.is_some_and(|line| line.root != tid)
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
        None | Some(Json::Null) => Ok(Ok(dict([
            ("version", Py::str(version)),
            ("type", Py::str("version")),
        ]))),
        Some(passage @ Json::Object(_)) => {
            let mut request = dict([
                ("version", Py::str(version)),
                ("type", Py::str("text-range")),
            ]);
            for key in ["part", "start", "end", "unit", "expected_excerpt"] {
                let value = match passage.get(key) {
                    None => Py::None,
                    Some(value) => match json_py(value) {
                        Some(value) => value,
                        None => return fwd("a passage value this can't spell"),
                    },
                };
                request.set(key, value);
            }
            Ok(Ok(request))
        }
        _ => Ok(Err(bad_request(
            "\"passage\" is {part, start, end, unit, expected_excerpt}",
        ))),
    }
}

fn owner_doer(by: &str) -> Doer<'_> {
    Doer {
        by,
        written_by: Some(UNATTRIBUTED.to_owned()),
        run: None,
        caused_by: None,
    }
}

/// The owner may act wherever the record lets anybody.
fn anywhere(_: &mut Rec<'_, '_>, _: Option<&str>) -> R<Result<(), Answer>> {
    Ok(Ok(()))
}

/// An interaction's answer for this door, or the refusal that ends the request.
fn held(ended: Held) -> R<Result<Py, Decision>> {
    match ended {
        Held::Done(out) => Ok(Ok(out)),
        Held::Refused(refusal) => Ok(Err(refused_dict(refusal))),
        Held::Barred(_) => fwd("a bar this door doesn't set"),
    }
}

struct Anchored {
    by: String,
    anchor: String,
    view: Py,
}

/// `commands._anchored` up to its act: the post, who, the place, and the anchor found or made.
fn anchored(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    tid: &str,
    body: &Json,
) -> R<Result<Anchored, Decision>> {
    if the_post(rec, tid)?.is_none() {
        return Ok(Err(not_a_post(tid)));
    }
    let by = match attributed(rec, body, "author")? {
        Ok(by) => by,
        Err(refusal) => return Ok(Err(refused_dict(refusal))),
    };
    let request = match place_of(rec, tid, body)? {
        Ok(request) => request,
        Err(bad) => return Ok(Err(bad)),
    };
    if let Some(refusal) = anchors::participant(rec, &by)? {
        return Ok(Err(refused_dict(refusal)));
    }
    let mut clock = Clock {
        now: world.now,
        new_id: &mut *world.new_id,
    };
    let made = anchors::find_or_create(rec, &mut clock, &request, &owner_doer(&by), &mut anywhere)?;
    let made = match held(made)? {
        Ok(made) => made,
        Err(decision) => return Ok(Err(decision)),
    };
    let view = anchors::with_view(rec, made)?;
    let Some(anchor) = view.get("anchor").and_then(Py::as_str).map(str::to_owned) else {
        return fwd("an anchor's answer with no anchor");
    };
    Ok(Ok(Anchored { by, anchor, view }))
}

/// `_done(st, {"post": tid, **out}, on=tid, anchor=..., anchor_view=...)`.
fn finish_anchored(tid: &str, on: Anchored, out: Py) -> Decision {
    let mut said = dict([("post", Py::str(tid))]);
    if let Py::Dict(items) = out {
        for (key, value) in items {
            said.set(&key, value);
        }
    }
    said.set("on", Py::str(tid));
    said.set("anchor", Py::str(&on.anchor));
    said.set("anchor_view", on.view);
    done(said)
}

/// `anchors.react` or `anchors.deep_dive` behind its operation key (`anchors.keyed`).
fn keyed_act(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    tid: &str,
    body: &Json,
    route: &str,
    asks: &[&str],
    write: fn(
        &mut Rec<'_, '_>,
        &mut Clock<'_>,
        &str,
        &Py,
        &Doer<'_>,
        &mut anchors::MayAct<'_>,
    ) -> R<Held>,
) -> R<Decision> {
    let on = match anchored(rec, world, tid, body)? {
        Ok(on) => on,
        Err(decision) => return Ok(decision),
    };
    let Some(said) = json_py(body) else {
        return fwd("a body this can't spell");
    };
    let mut request = dict([("route", Py::str(route)), ("anchor", Py::str(&on.anchor))]);
    for key in asks {
        request.set(key, said.get(key).cloned().unwrap_or(Py::None));
    }
    match prior_outcome(rec, &on.by, body.get("op"), &request)? {
        Some(Ok(replayed)) => return Ok(finish_anchored(tid, on, replayed)),
        Some(Err(refusal)) => return Ok(refused_dict(refusal)),
        None => {}
    }
    let mut clock = Clock {
        now: world.now,
        new_id: &mut *world.new_id,
    };
    let ended = write(
        rec,
        &mut clock,
        &on.anchor,
        &said,
        &owner_doer(&on.by),
        &mut anywhere,
    )?;
    let out = match held(ended)? {
        Ok(out) => out,
        Err(decision) => return Ok(decision),
    };
    if let Some(op) = body
        .get("op")
        .and_then(Json::as_str)
        .filter(|s| !s.is_empty())
    {
        record_keyed_outcome(rec, world, &on.by, op, &request, &out, None)?;
    }
    Ok(finish_anchored(tid, on, out))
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
    let on = match anchored(rec, world, tid, body)? {
        Ok(on) => on,
        Err(decision) => return Ok(decision),
    };
    let (by, aid) = (on.by.clone(), on.anchor.clone());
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
        ("post", operation.get("turn").cloned().unwrap_or(Py::None)),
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
    Ok(finish_anchored(tid, on, posted))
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
        let Ok(exp) = agent_post::owe_addressed(rec, world, &cid, tid, &by, participant, because)?
        else {
            return Ok(Decision::NeedsOffers);
        };
        out.set("dispatched", Py::int(1));
        out.set("expectation", Py::str(&exp));
        dispatch.push(exp);
    }
    if op_truthy && let Some(op) = op_val.and_then(Json::as_str) {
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
        Command::Reactions(tid) => keyed_act(
            rec,
            world,
            tid,
            body,
            "react",
            &["token", "changes", "because"],
            anchors::react,
        ),
        Command::DeepDives(tid) => keyed_act(
            rec,
            world,
            tid,
            body,
            "deep-dive",
            &["why", "name"],
            anchors::deep_dive,
        ),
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
                *said
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(other);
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

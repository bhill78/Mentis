//! Body-aware ownership for Perspective lifecycle writes. Grounded preparation/finalization stays
//! on its specialized compatibility path; durable identity, wording, selection and lifecycle are
//! recorded here by the one Rust writer.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use mentis_record::pyjson::{self, Py};
use mentis_record::write::{ActRecord, EntryRecord, Txn, WriteError};
use mentis_record::{Flow, Param, ReadClass};
use serde_json::{Map, Value as Json};
use sha2::{Digest, Sha256};
use tokio::net::TcpStream;

use super::Shared;
use super::answers::{self, Written};
use super::door::read_body;
use super::head::Head;

pub const BODY_MOST: u64 = 128 * 1024;
const TEXT_MAX: usize = 65_536;
const KEYED: &str = "operation-keyed";
const PERSPECTIVE_ACT: &str = "magnet-perspective-event";
const OWNER: &str = "SELECT id FROM entry WHERE def_name = 'participant' AND +family = 'entry' \
    AND json_extract(body, '$.about') = 'the owner' ORDER BY seq LIMIT 1";
const DEFINITION: &str = "SELECT def_version FROM entry WHERE family = 'definition' \
    AND def_name = ?1 ORDER BY def_version DESC, seq LIMIT 1";
const NODE_KIND: &str = "SELECT def_name FROM entry WHERE id = ?1";
const TOPIC_HOME: &str = "SELECT link_to FROM entry INDEXED BY idx_entry_link_from \
    WHERE link_from = ?1 AND link_relation = 'topic-of' ORDER BY seq LIMIT 1";
pub(crate) const LAST_EVENT: &str = "SELECT seq,turn,detail FROM operational \
    INDEXED BY idx_operational_conversation WHERE conversation=?1 AND act='magnet-perspective-event' \
    AND json_extract(detail,'$.magnet')=?2 AND json_extract(detail,'$.perspective') IS ?3 \
    AND json_extract(detail,'$.event')=?4 ORDER BY seq DESC LIMIT 1";
const LAST_TOPIC_EVENT: &str = "SELECT seq,turn,detail FROM operational \
    INDEXED BY idx_operational_conversation WHERE conversation=?1 AND act='magnet-perspective-event' \
    AND json_extract(detail,'$.magnet')=?2 AND json_extract(detail,'$.perspective') IS ?3 \
    ORDER BY seq DESC LIMIT 1";
const LAST_MAGNET_EVENT: &str = "SELECT seq,turn,detail FROM operational \
    INDEXED BY idx_operational_conversation WHERE conversation=?1 AND act='magnet-perspective-event' \
    AND json_extract(detail,'$.magnet')=?2 AND json_extract(detail,'$.event')=?3 \
    ORDER BY seq DESC LIMIT 1";
const STANDING: &str = "SELECT json_extract(detail,'$.perspective') FROM operational \
    INDEXED BY idx_operational_conversation WHERE conversation=?1 AND act='magnet-perspective-event' \
    AND json_extract(detail,'$.magnet')=?2 AND json_extract(detail,'$.event')='created' \
    AND json_extract(detail,'$.data.standing') IS 1 ORDER BY seq LIMIT 1";
pub(super) const PRIOR_KEY: &str = "SELECT id,detail FROM operational INDEXED BY idx_operational_actor \
    WHERE actor=?1 AND act='operation-keyed' AND json_extract(detail,'$.op')=?2 ORDER BY seq";

pub const STATEMENTS: [&str; 36] = [
    OWNER, DEFINITION, NODE_KIND, TOPIC_HOME, LAST_EVENT, LAST_TOPIC_EVENT, LAST_MAGNET_EVENT,
    STANDING, PRIOR_KEY, super::perspective_grounded::INTENT_EVENT,
    super::perspective_grounded::INTENT_BINDING,
    super::perspective_grounded::REQUEST_ACT, super::perspective_grounded::REQUEST_TURN,
    super::perspective_evidence::ADMISSION, super::perspective_evidence::PURGED,
    super::perspective_evidence::BATCH_EVENT,
    super::perspective_grounded::QUESTION_EVENT, super::perspective_grounded::TOPIC_THROUGH,
    super::perspective_grounded::TOPIC_EVENTS, super::perspective_grounded::STANDING,
    super::perspective_grounded::START_FOR_REQUEST, super::perspective_grounded::RECEIPT_EVENT,
    super::perspective_grounded::START_FOR_EXECUTION,
    super::perspective_grounded::STARTS_FOR_ACTOR,
    super::perspective_grounded::OFFERED_FOR_RUN,
    super::perspective_grounded::DELIVERIES_FOR_ACTOR,
    super::perspective_grounded::RETURNED_FOR_REQUEST,
    super::perspective_grounded::ANSWER_ENTRY,
    super::perspective_grounded::ANSWER_HOME,
    super::perspective_grounded::ANSWER_ACTS,
    super::perspective_grounded::RUN_ENDS,
    super::perspective_grounded::SUMMARY_CURRENT_POST,
    super::perspective_grounded::SUMMARY_CUTOFF,
    super::perspective_grounded::SUMMARY_QUESTION,
    super::perspective_grounded::LATEST_ACTIVATION,
    super::perspective_grounded::LAST_ANSWER,
];

pub enum Ended {
    Answered(Written),
    NotOwned,
    ClientGone,
}

#[derive(Clone, Debug)]
enum Asked {
    Create { parent: Option<String> },
    Selected,
    Question,
    Rename,
    Challenge,
    Retire,
    Resume,
    Prepare,
    Bind,
    Reconcile,
    Finalize,
    Answer,
}

fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |value| value.as_secs_f64())
}

fn json_py(value: &Json) -> Result<Py, String> {
    pyjson::loads(&serde_json::to_string(value).map_err(|error| error.to_string())?)
        .ok_or_else(|| "the Perspective request is not canonical JSON".into())
}

fn text_col(row: &dyn mentis_record::Row, at: usize) -> Option<String> {
    row.value(at).ok()?.text().map(str::to_owned)
}

fn one_text(tx: &mut Txn<'_>, sql: &'static str, params: &[Param<'_>]) -> Result<Option<String>, WriteError> {
    let mut found = None;
    tx.query(sql, params, &mut |row| {
        found = text_col(row, 0);
        Ok(Flow::Stop)
    })?;
    Ok(found)
}

fn definition(tx: &mut Txn<'_>, name: &str) -> Result<i64, WriteError> {
    let mut found = None;
    tx.query(DEFINITION, &[Param::Text(name)], &mut |row| {
        found = row.value(0)?.integer();
        Ok(Flow::Stop)
    })?;
    found.ok_or_else(|| WriteError::Unsure { detail: format!("the record defines no {name}") })
}

pub(super) fn append_link(
    tx: &mut Txn<'_>, at: f64, from: &str, to: &str, relation: &str,
    reason: &str, actor: &str,
) -> Result<String, WriteError> {
    let id = super::door::new_id("ent");
    let version = definition(tx, relation)?;
    tx.append_entry(&EntryRecord {
        id: id.clone(), family: "entry".into(), def_name: Some(relation.into()),
        def_version: Some(version),
        body: pyjson::dict([("reason", Py::str(reason))]), attributed_to: actor.into(),
        written_by: Some("unattributed-local-request".into()), recorded_at: at, origin: None,
        link_from: Some(from.into()), link_to: Some(to.into()),
        link_relation: Some(relation.into()), link_relation_version: Some(version),
    })?;
    Ok(id)
}

pub(super) fn artifact_path(root: &Path, digest: &str) -> std::path::PathBuf {
    root.join("artifacts").join("sha256").join(&digest[..2]).join(digest)
}

pub(super) fn held_bytes(root: &Path, digest: &str) -> Option<Vec<u8>> {
    if digest.len() != 64 || !digest.bytes().all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()) {
        return None;
    }
    std::fs::read(artifact_path(root, digest)).ok()
}

pub(super) fn definition_bytes(root: &Path, mid: &str) -> Option<Vec<u8>> {
    if !mid.starts_with("mag-") || mid.len() > 64
        || !mid[4..].bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    {
        return None;
    }
    std::fs::read(root.join("presentation").join("magnets").join(format!("{mid}.json"))).ok()
}

pub(super) fn hold(
    tx: &mut Txn<'_>, root: &Path, at: f64, actor: &str, mid: &str,
    value: &Json, name: &str,
) -> Result<Json, WriteError> {
    let data = serde_json::to_vec(value).map_err(|error| WriteError::Unsure { detail: error.to_string() })?;
    let digest: String = Sha256::digest(&data).iter().map(|byte| format!("{byte:02x}")).collect();
    let fresh = crate::artifacts::put(&artifact_path(root, &digest), &data, &digest).map_err(|stop| match stop {
        crate::artifacts::Stop::Write(error) => error,
        crate::artifacts::Stop::Forward(why) => WriteError::Unsure { detail: why.into() },
    })?;
    let admission = super::door::new_id("adm");
    tx.append_entry(&EntryRecord {
        id: admission.clone(), family: "admission".into(), def_name: Some("admission".into()),
        def_version: Some(1),
        body: pyjson::dict([
            ("source", Py::str(format!("magnet-perspective:{mid}"))),
            ("locator", Py::str(format!("sha256:{digest}"))), ("observed_at", Py::None),
            ("admitted_at", Py::Float(at)), ("payload", Py::None),
            ("payload_type", Py::str("application/json")),
            ("envelope", pyjson::dict([
                ("size", Py::int(data.len())), ("door", Py::str("magnet-perspective")),
                ("claimed_name", Py::str(format!("{mid}-{name}.json"))),
                ("claimed_media_type", Py::str("application/json")),
            ])),
            ("content", Py::str("held")), ("batch", Py::None),
        ]),
        attributed_to: actor.into(), written_by: Some("unattributed-local-request".into()),
        recorded_at: at, origin: None, link_from: None, link_to: None,
        link_relation: None, link_relation_version: None,
    })?;
    let act = super::door::new_id("opr");
    tx.append_act(&ActRecord {
        id: act.clone(), at, actor: actor.into(), act: "artifact-submitted".into(),
        about: Some(Py::List(vec![Py::str(&admission)])),
        detail: Some(pyjson::dict([
            ("digest", Py::str(&digest)), ("size", Py::int(data.len())),
            ("claimed_name", Py::str(format!("{mid}-{name}.json"))), ("new_blob", Py::Bool(fresh)),
        ])), ..ActRecord::default()
    })?;
    append_link(tx, at, &act, &admission, "produced", "bytes crossed into Mentis", actor)?;
    Ok(serde_json::json!({"ref": admission, "digest": digest, "size": data.len(),
        "media_type": "application/json"}))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn hold_bytes(
    tx: &mut Txn<'_>, root: &Path, at: f64, actor: &str, bytes: &[u8], source: &str,
    door: &str, claimed_name: &str, media_type: &str,
) -> Result<Json, WriteError> {
    let digest: String = Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect();
    let fresh = crate::artifacts::put(&artifact_path(root, &digest), bytes, &digest).map_err(|stop| match stop {
        crate::artifacts::Stop::Write(error) => error,
        crate::artifacts::Stop::Forward(why) => WriteError::Unsure { detail: why.into() },
    })?;
    let admission = super::door::new_id("adm");
    tx.append_entry(&EntryRecord {
        id: admission.clone(), family: "admission".into(), def_name: Some("admission".into()),
        def_version: Some(1),
        body: pyjson::dict([
            ("source", Py::str(source)), ("locator", Py::str(format!("sha256:{digest}"))),
            ("observed_at", Py::None), ("admitted_at", Py::Float(at)), ("payload", Py::None),
            ("payload_type", Py::str(media_type)),
            ("envelope", pyjson::dict([
                ("size", Py::int(bytes.len())), ("door", Py::str(door)),
                ("claimed_name", Py::str(claimed_name)), ("claimed_media_type", Py::str(media_type)),
            ])),
            ("content", Py::str("held")), ("batch", Py::None),
        ]),
        attributed_to: actor.into(), written_by: Some("unattributed-local-request".into()),
        recorded_at: at, origin: None, link_from: None, link_to: None,
        link_relation: None, link_relation_version: None,
    })?;
    let act = super::door::new_id("opr");
    tx.append_act(&ActRecord {
        id: act.clone(), at, actor: actor.into(), act: "artifact-submitted".into(),
        about: Some(Py::List(vec![Py::str(&admission)])),
        detail: Some(pyjson::dict([
            ("digest", Py::str(&digest)), ("size", Py::int(bytes.len())),
            ("claimed_name", Py::str(claimed_name)), ("new_blob", Py::Bool(fresh)),
        ])), ..ActRecord::default()
    })?;
    append_link(tx, at, &act, &admission, "produced", "bytes crossed into Mentis", actor)?;
    Ok(serde_json::json!({"ref": admission, "digest": digest, "size": bytes.len(),
        "media_type": media_type}))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn event(
    tx: &mut Txn<'_>, root: &Path, at: f64, actor: &str, conversation: &str,
    mid: &str, brain: &str, topic: Option<&str>, verb: &str, data: Json, snapshot: Option<Json>,
) -> Result<Json, WriteError> {
    tx.ensure_writable(&topic.map_or(vec![conversation], |topic| vec![conversation, topic]))?;
    let snapshot = match snapshot {
        Some(snapshot) => snapshot,
        None => hold(tx, root, at, actor, mid, &serde_json::json!({
            "format": "mentis.magnet-perspective", "version": 1, "kind": "event",
            "brain": brain, "magnet": mid, "perspective": topic, "event": verb, "data": data
        }), "record")?,
    };
    let label = data.get("text").or_else(|| data.get("name")).or_else(|| data.get("reason"))
        .and_then(Json::as_str).unwrap_or(verb);
    let turn = super::door::new_id("ent");
    let contribution_version = definition(tx, "contribution")?;
    let parts = Py::List(vec![
        pyjson::dict([("type", Py::str("text")), ("text", Py::str(format!("Perspective {verb}: {label}")))]),
        pyjson::dict([
            ("type", Py::str("file")),
            ("ref", Py::str(snapshot.get("ref").and_then(Json::as_str).unwrap_or(""))),
            ("media_type", Py::str("application/json")),
            ("alt", Py::str(format!("Perspective {verb}"))),
        ]),
    ]);
    tx.append_entry(&EntryRecord {
        id: turn.clone(), family: "entry".into(), def_name: Some("contribution".into()),
        def_version: Some(contribution_version),
        body: pyjson::dict([("parts", parts), ("addressed_to", Py::List(Vec::new()))]),
        attributed_to: actor.into(), written_by: Some("unattributed-local-request".into()),
        recorded_at: at, origin: None, link_from: None, link_to: None,
        link_relation: None, link_relation_version: None,
    })?;
    append_link(tx, at, &turn, conversation, "in-conversation", "said here", actor)?;
    if let Some(topic) = topic {
        append_link(tx, at, &turn, topic, "about-topic", "about this topic", actor)?;
    }
    tx.append_act(&ActRecord {
        id: super::door::new_id("opr"), at, actor: actor.into(), act: "turn-said".into(),
        conversation: Some(conversation.into()), turn: Some(turn.clone()),
        detail: Some(pyjson::dict([("action", Py::str("record-only"))])),
        ..ActRecord::default()
    })?;
    let id = super::door::new_id("opr");
    let appended = tx.append_act(&ActRecord {
        id, at, actor: actor.into(), act: PERSPECTIVE_ACT.into(),
        conversation: Some(conversation.into()), turn: Some(turn.clone()),
        about: Some(Py::List(topic.into_iter().map(Py::str).collect())),
        detail: Some(pyjson::dict([
            ("magnet", Py::str(mid)),
            ("perspective", topic.map(Py::str).unwrap_or(Py::None)),
            ("event", Py::str(verb)), ("snapshot", json_py(&snapshot).map_err(|detail| WriteError::Unsure { detail })?),
            ("data", json_py(&data).map_err(|detail| WriteError::Unsure { detail })?),
        ])), ..ActRecord::default()
    })?;
    let mut detail = serde_json::json!({"magnet": mid, "perspective": topic, "event": verb,
        "snapshot": snapshot, "data": data}).as_object().cloned().unwrap();
    detail.insert("seq".into(), Json::from(appended.seq));
    detail.insert("post".into(), Json::String(turn));
    Ok(Json::Object(detail))
}

fn last_event(
    tx: &mut Txn<'_>, conversation: &str, mid: &str, topic: Option<&str>, verb: &str,
) -> Result<Option<(i64, Json)>, WriteError> {
    let mut found = None;
    tx.query(LAST_EVENT, &[
        Param::Text(conversation), Param::Text(mid), topic.map(Param::Text).unwrap_or(Param::Null),
        Param::Text(verb),
    ], &mut |row| {
        let seq = row.value(0)?.integer().unwrap_or(0);
        let turn = text_col(row, 1).unwrap_or_default();
        let mut value: Map<String, Json> = text_col(row, 2).and_then(|raw| serde_json::from_str(&raw).ok()).unwrap_or_default();
        value.insert("seq".into(), Json::from(seq)); value.insert("post".into(), Json::String(turn));
        found = Some((seq, Json::Object(value)));
        Ok(Flow::Stop)
    })?;
    Ok(found)
}

fn last_topic_event(
    tx: &mut Txn<'_>, conversation: &str, mid: &str, topic: Option<&str>,
) -> Result<Option<(i64, Json)>, WriteError> {
    let mut found = None;
    tx.query(LAST_TOPIC_EVENT, &[
        Param::Text(conversation), Param::Text(mid), topic.map(Param::Text).unwrap_or(Param::Null),
    ], &mut |row| {
        let seq = row.value(0)?.integer().unwrap_or(0);
        let turn = text_col(row, 1).unwrap_or_default();
        let mut value: Map<String, Json> = text_col(row, 2)
            .and_then(|raw| serde_json::from_str(&raw).ok()).unwrap_or_default();
        value.insert("seq".into(), Json::from(seq));
        value.insert("post".into(), Json::String(turn));
        found = Some((seq, Json::Object(value)));
        Ok(Flow::Stop)
    })?;
    Ok(found)
}

fn selected(tx: &mut Txn<'_>, conversation: &str, mid: &str) -> Result<Option<Json>, WriteError> {
    let mut found = None;
    tx.query(LAST_MAGNET_EVENT, &[
        Param::Text(conversation), Param::Text(mid), Param::Text("selected")
    ], &mut |row| {
        found = text_col(row, 2).and_then(|raw| serde_json::from_str::<Json>(&raw).ok())
            .and_then(|detail| detail.get("data")?.get("selected").cloned());
        Ok(Flow::Stop)
    })?;
    Ok(found)
}

pub(super) fn topic(tx: &mut Txn<'_>, conversation: &str, mid: &str, topic: &str) -> Result<(), WriteError> {
    if one_text(tx, TOPIC_HOME, &[Param::Text(topic)])?.as_deref() != Some(conversation)
        || last_event(tx, conversation, mid, Some(topic), "created")?.is_none()
    {
        return Err(WriteError::Refused { detail: "this Topic is not a recorded Perspective of this Magnet".into() });
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn operation(
    tx: &mut Txn<'_>, root: &Path, at: f64, actor: &str, conversation: &str,
    mid: &str, topic_id: Option<&str>, asked: &Asked, body: &Json,
    live_grant: Option<&crate::artifacts::Grant>,
    objects: Option<&crate::objectref::Readings>,
) -> Result<Json, WriteError> {
    let reason = body.get("reason").cloned().unwrap_or(Json::Null);
    let brain = body.get("brain").and_then(Json::as_str).unwrap_or("");
    match asked {
        Asked::Create { parent } => {
            if body.get("standing").and_then(Json::as_bool) == Some(true)
                && let Some(existing) = one_text(tx, STANDING, &[Param::Text(conversation), Param::Text(mid)])?
            {
                let question = last_event(tx, conversation, mid, Some(&existing), "question")?
                    .and_then(|(_, row)| row.get("snapshot").cloned()).unwrap_or(Json::Null);
                let event = last_topic_event(tx, conversation, mid, Some(&existing))?
                    .map(|(_, row)| row).unwrap_or(Json::Null);
                return Ok(serde_json::json!({"perspective": existing, "question": question,
                    "event": event, "standing": true, "existing": true}));
            }
            let name = body.get("name").and_then(Json::as_str).unwrap();
            let question_words = body.get("question").and_then(Json::as_str).unwrap();
            let topic = super::door::new_id("ent");
            let topic_version = definition(tx, "topic")?;
            tx.append_entry(&EntryRecord {
                id: topic.clone(), family: "entry".into(), def_name: Some("topic".into()),
                def_version: Some(topic_version),
                body: pyjson::dict([("name", Py::str(name)), ("about", Py::str(format!("Perspective of Magnet {mid}")))]),
                attributed_to: actor.into(), written_by: Some("unattributed-local-request".into()),
                recorded_at: at, origin: Some("human".into()), link_from: None, link_to: None,
                link_relation: None, link_relation_version: None,
            })?;
            append_link(tx, at, &topic, &topic, "establishes", "created directly", actor)?;
            append_link(tx, at, &topic, conversation, "topic-of", "organises this conversation", actor)?;
            let mut created_data = serde_json::json!({"name": name, "parent": parent, "reason": reason});
            if body.get("standing").and_then(Json::as_bool) == Some(true) {
                created_data["standing"] = Json::Bool(true);
            }
            event(tx, root, at, actor, conversation, mid, brain, Some(&topic), "created", created_data, None)?;
            let question_value = serde_json::json!({
                "format": "mentis.magnet-perspective", "version": 1, "kind": "question",
                "brain": brain, "magnet": mid, "perspective": topic,
                "text": question_words, "reason": reason
            });
            let snapshot = hold(tx, root, at, actor, mid, &question_value, "question")?;
            let row = event(tx, root, at, actor, conversation, mid, brain, Some(&topic), "question",
                serde_json::json!({"text": question_words, "reason": reason}), Some(snapshot.clone()))?;
            let mut out = serde_json::json!({"perspective": topic, "question": snapshot, "event": row});
            if body.get("standing").and_then(Json::as_bool) == Some(true) { out["standing"] = Json::Bool(true); }
            Ok(out)
        }
        Asked::Selected => {
            let selected = body.get("perspective").and_then(Json::as_str);
            if let Some(selected) = selected {
                topic(tx, conversation, mid, selected)?;
                let retired = last_event(tx, conversation, mid, Some(selected), "retired")?;
                let resumed = last_event(tx, conversation, mid, Some(selected), "resumed")?;
                if retired.as_ref().is_some_and(|ended| resumed.as_ref().is_none_or(|again| ended.0 > again.0)) {
                    return Err(WriteError::Refused { detail: "Resume this Perspective before selecting it".into() });
                }
            }
            let row = event(tx, root, at, actor, conversation, mid, brain, selected, "selected",
                serde_json::json!({"selected": selected}), None)?;
            Ok(serde_json::json!({"selected": selected, "event": row}))
        }
        other => {
            let topic_id = topic_id.ok_or_else(|| WriteError::Refused { detail: "a Perspective is required".into() })?;
            topic(tx, conversation, mid, topic_id)?;
            match other {
                Asked::Prepare => super::perspective_grounded::prepare(
                    tx, root, at, actor, conversation, mid, topic_id, body, objects),
                Asked::Bind => super::perspective_grounded::bind(
                    tx, root, at, actor, conversation, mid, topic_id, body),
                Asked::Reconcile => super::perspective_grounded::reconcile(
                    tx, root, at, actor, conversation, mid, topic_id, body, live_grant, objects),
                Asked::Finalize => super::perspective_grounded::finalize(
                    tx, root, at, actor, conversation, mid, topic_id, body, live_grant, objects),
                Asked::Answer => super::perspective_grounded::direct_answer(
                    tx, root, at, actor, conversation, mid, topic_id, body),
                Asked::Question => {
                    let words = body.get("text").and_then(Json::as_str).unwrap();
                    let value = serde_json::json!({"format": "mentis.magnet-perspective", "version": 1,
                        "kind": "question", "brain": brain, "magnet": mid, "perspective": topic_id,
                        "text": words, "reason": reason});
                    let snapshot = hold(tx, root, at, actor, mid, &value, "question")?;
                    let row = event(tx, root, at, actor, conversation, mid, brain, Some(topic_id), "question",
                        serde_json::json!({"text": words, "reason": reason}), Some(snapshot.clone()))?;
                    Ok(serde_json::json!({"perspective": topic_id, "question": snapshot, "event": row}))
                }
                Asked::Rename => {
                    let row = event(tx, root, at, actor, conversation, mid, brain, Some(topic_id), "rename",
                        serde_json::json!({"name": body.get("name").cloned().unwrap()}), None)?;
                    Ok(serde_json::json!({"perspective": topic_id, "event": row}))
                }
                Asked::Challenge | Asked::Retire | Asked::Resume => {
                    let verb = match other { Asked::Challenge => "challenged", Asked::Retire => "retired", _ => "resumed" };
                    let mut data = Map::new();
                    if let Some(value) = body.get("text") { data.insert("text".into(), value.clone()); }
                    if body.get("reason").is_some() { data.insert("reason".into(), reason.clone()); }
                    let row = event(tx, root, at, actor, conversation, mid, brain, Some(topic_id), verb, Json::Object(data), None)?;
                    if matches!(other, Asked::Retire)
                        && selected(tx, conversation, mid)? == Some(Json::String(topic_id.into()))
                    {
                        event(tx, root, at, actor, conversation, mid, brain, None, "selected",
                            serde_json::json!({"selected": null}), None)?;
                    }
                    Ok(serde_json::json!({"perspective": topic_id, "event": row}))
                }
                Asked::Create { .. } | Asked::Selected => unreachable!(),
            }
        }
    }
}

fn parse_path(path: &str) -> Option<(String, Option<String>, Asked)> {
    let parts = path.strip_prefix("/fluid/api/magnets/")?.split('/').collect::<Vec<_>>();
    if parts.len() < 2 || parts[1] != "perspectives" { return None; }
    match parts.as_slice() {
        [mid, "perspectives"] => Some(((*mid).into(), None, Asked::Create { parent: None })),
        [mid, "perspectives", "selected"] => Some(((*mid).into(), None, Asked::Selected)),
        [mid, "perspectives", topic, "question"] => Some(((*mid).into(), Some((*topic).into()), Asked::Question)),
        [mid, "perspectives", topic, "rename"] => Some(((*mid).into(), Some((*topic).into()), Asked::Rename)),
        [mid, "perspectives", topic, "challenge"] => Some(((*mid).into(), Some((*topic).into()), Asked::Challenge)),
        [mid, "perspectives", topic, "retire"] => Some(((*mid).into(), Some((*topic).into()), Asked::Retire)),
        [mid, "perspectives", topic, "resume"] => Some(((*mid).into(), Some((*topic).into()), Asked::Resume)),
        [mid, "perspectives", topic, "prepare"] => Some(((*mid).into(), Some((*topic).into()), Asked::Prepare)),
        [mid, "perspectives", topic, "bind"] => Some(((*mid).into(), Some((*topic).into()), Asked::Bind)),
        [mid, "perspectives", topic, "reconcile"] => Some(((*mid).into(), Some((*topic).into()), Asked::Reconcile)),
        [mid, "perspectives", topic, "finalize"] => Some(((*mid).into(), Some((*topic).into()), Asked::Finalize)),
        [mid, "perspectives", topic, "answer"] => Some(((*mid).into(), Some((*topic).into()), Asked::Answer)),
        [mid, "perspectives", topic, "branch"] => Some(((*mid).into(), None, Asked::Create { parent: Some((*topic).into()) })),
        _ => None,
    }
}

struct Invalid {
    code: &'static str,
    error: String,
}

fn invalid(code: &'static str, error: impl Into<String>) -> Invalid {
    Invalid { code, error: error.into() }
}

fn validate(asked: &Asked, body: &Json) -> Result<(), Invalid> {
    let object = body.as_object()
        .ok_or_else(|| invalid("invalid-fields", "a Perspective operation is a JSON object"))?;
    let allowed: &[&str] = match asked {
        Asked::Create { .. } => &["brain", "op", "name", "question", "reason", "standing"],
        Asked::Selected => &["brain", "op", "perspective"],
        Asked::Question => &["brain", "op", "text", "reason"],
        Asked::Rename => &["brain", "op", "name"],
        Asked::Challenge => &["brain", "op", "text", "reason"],
        Asked::Retire | Asked::Resume => &["brain", "op", "reason"],
        Asked::Prepare => &["brain", "op", "question", "batches", "selections", "priors", "declared_context", "continuation"],
        Asked::Bind => &["brain", "op", "intent", "request"],
        Asked::Reconcile => &["brain", "op", "intent", "execution", "declared_context", "purpose"],
        Asked::Finalize => &["brain", "op", "intent", "execution", "answer"],
        Asked::Answer => &["brain", "op", "text", "reason", "regenerate"],
    };
    if object.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Err(invalid("invalid-fields", "this Perspective operation carries unsupported fields"));
    }
    let op = object.get("op").and_then(Json::as_str)
        .filter(|value| !value.trim().is_empty() && value.len() <= 160)
        .ok_or_else(|| invalid("operation-required", "op is a nonempty operation key of at most 160 characters"))?;
    let _ = op;
    let checked = |field: &str, empty: bool| -> Result<(), Invalid> {
        let value = object.get(field).and_then(Json::as_str)
            .filter(|value| value.len() <= TEXT_MAX && (empty || !value.trim().is_empty()));
        value.map(|_| ()).ok_or_else(|| invalid("invalid-text",
            format!("{field} must be text of at most {TEXT_MAX} characters")))
    };
    match asked {
        Asked::Create { .. } => { checked("name", false)?; checked("question", false)?; }
        Asked::Question | Asked::Challenge => checked("text", false)?,
        Asked::Rename => checked("name", false)?,
        Asked::Prepare => {
            checked("question", false)?;
            for field in ["batches", "selections"] {
                if !object.get(field).is_some_and(Json::is_array) {
                    return Err(invalid("invalid-fields", format!("{field} is a list")));
                }
            }
            for field in ["priors", "declared_context"] {
                if object.contains_key(field) && !object.get(field).is_some_and(Json::is_array) {
                    return Err(invalid("invalid-fields", format!("{field} is a list")));
                }
            }
            if object.contains_key("continuation") && !object.get("continuation").is_some_and(Json::is_boolean) {
                return Err(invalid("invalid-continuation", "continuation is true or false"));
            }
        }
        Asked::Reconcile => {
            checked("intent", false)?;
            if !matches!(object.get("purpose").and_then(Json::as_str),
                Some("resume" | "attach" | "display" | "reuse"))
            {
                return Err(invalid("purpose-required", "reconcile for resume, attach, display or reuse"));
            }
            if object.contains_key("declared_context") && !object.get("declared_context").is_some_and(Json::is_array) {
                return Err(invalid("invalid-fields", "declared_context is a list"));
            }
            if object.contains_key("execution")
                && !object.get("execution").is_some_and(|value| value.is_null() || value.is_string())
            {
                return Err(invalid("invalid-fields", "execution is text or null"));
            }
        }
        Asked::Finalize => {
            for field in ["intent", "execution", "answer"] { checked(field, false)?; }
        }
        Asked::Answer => {
            if object.contains_key("text") { checked("text", false)?; }
            if object.contains_key("regenerate") && !object.get("regenerate").is_some_and(Json::is_boolean) {
                return Err(invalid("invalid-regenerate", "regenerate is true or false"));
            }
        }
        _ => {}
    }
    if object.contains_key("reason") && !object.get("reason").is_some_and(|value| value.is_null() || value.as_str().is_some_and(|value| value.len() <= TEXT_MAX)) {
        return Err(invalid("invalid-text", format!("reason must be text of at most {TEXT_MAX} characters")));
    }
    Ok(())
}

fn response(status: u16, value: Json, client_closes: bool) -> Ended {
    Ended::Answered(answers::send_json(status, &value.to_string(), false, client_closes))
}

#[allow(clippy::too_many_arguments)]
pub async fn post(
    client: &mut TcpStream, head: &Head, target: &str, path: &str, buffer: &mut Vec<u8>,
    still_unread: &mut bool, shared: &Shared, client_closes: bool,
) -> Ended {
    let Some((mid, topic_id, mut asked)) = parse_path(path) else { return Ended::NotOwned; };
    if target != path || !head.has_value("Content-Length") || head.content_length() == 0
        || head.content_length() > BODY_MOST
        || head.get("Content-Type").and_then(|value| value.split(';').next())
            .is_none_or(|value| !value.trim().eq_ignore_ascii_case("application/json"))
    { return Ended::NotOwned; }
    let length = head.content_length() as usize;
    if !read_body(client, buffer, length).await { return Ended::ClientGone; }
    let body: Json = match serde_json::from_slice(&buffer[..length]) { Ok(value) => value, Err(_) => return Ended::NotOwned };
    if let Asked::Create { parent: Some(parent) } = &asked {
        // A branch validates its parent before creating the child; the writer does that below.
        asked = Asked::Create { parent: Some(parent.clone()) };
    }
    if let Err(error) = validate(&asked, &body) {
        buffer.drain(..length); *still_unread = false;
        return response(422, serde_json::json!({"refused": true, "code": error.code, "error": error.error}), client_closes);
    }
    let brain = body.get("brain").and_then(Json::as_str);
    if shared.brain_key.as_ref().ok().and_then(|value| value.as_deref()) != brain {
        buffer.drain(..length); *still_unread = false;
        return response(422, serde_json::json!({"refused": true, "code": "wrong-brain", "error": "this intent belongs to another Brain instance"}), client_closes);
    }
    // `mentis.magnet.read`, the one native check of a definition: one Python calls Unreadable (or
    // only it can read) is Python's to answer, with the body still unread.
    let definition: Json = match crate::magnet_scope::read_definition(shared.mirror.brain(), &mid) {
        crate::magnet_scope::Definition::Config(config) => match serde_json::from_str(&config.dumps()) {
            Ok(value) => value,
            Err(_) => return Ended::NotOwned,
        },
        crate::magnet_scope::Definition::Missing => { buffer.drain(..length); *still_unread = false; return response(422, serde_json::json!({"refused": true, "code": "missing-magnet", "error": "this Magnet has no definition"}), client_closes); }
        _ => return Ended::NotOwned,
    };
    let Some(conversation) = definition.get("conversation").and_then(Json::as_str).map(str::to_owned) else {
        buffer.drain(..length); *still_unread = false;
        return response(422, serde_json::json!({"refused": true, "code": "conversation-required", "error": "Open the Magnet's own Conversation before creating a Perspective"}), client_closes);
    };
    let live_grant = if matches!(asked, Asked::Reconcile | Asked::Finalize) {
        let mut run = None;
        if let Ok(mut scope) = shared.context.record.read_scope(ReadClass::Foreground) {
            if let Some(execution) = body.get("execution").and_then(Json::as_str) {
                let _ = scope.query(super::perspective_grounded::START_FOR_EXECUTION,
                    &[Param::Text(execution)], &mut |row| {
                        run = text_col(row, 0); Ok(Flow::Stop)
                    });
            } else {
                let identity = body.get("intent").and_then(Json::as_str).unwrap_or("");
                let mut request = None;
                let binding = scope.query(super::perspective_grounded::INTENT_BINDING, &[
                    Param::Text(&conversation), Param::Text(&mid),
                    Param::Text(topic_id.as_deref().unwrap_or("")), Param::Text(identity),
                ], &mut |row| {
                    request = text_col(row, 0).and_then(|raw| serde_json::from_str::<Json>(&raw).ok())
                        .and_then(|detail| detail.get("data")?.get("request")?.as_str().map(str::to_owned));
                    Ok(Flow::Stop)
                });
                if binding.is_ok()
                    && let Some(request) = request {
                        let _ = scope.query(super::perspective_grounded::START_FOR_REQUEST,
                            &[Param::Text(&request)], &mut |row| {
                                run = text_col(row, 0); Ok(Flow::Stop)
                            });
                    }
            }
        }
        run.as_deref().and_then(|run| shared.mirror.grant_for_run(run)).and_then(|grant| {
            let identity = grant.identity?;
            Some(crate::artifacts::Grant {
                scope: grant.scope, participant: identity.participant,
                execution: identity.instance, runtime: identity.runtime,
                expectation: identity.expectation, conversation: identity.conversation,
                delivered: grant.delivered, operations: grant.operations, run: identity.run,
                persona: identity.persona, host: identity.host,
            })
        })
    } else { None };
    let Some(writer) = shared.writer() else { return Ended::NotOwned; };
    let request = serde_json::json!({"route": "magnet-perspective", "magnet": mid,
        "perspective": topic_id, "verb": match &asked {
            Asked::Create { parent: None } => "create", Asked::Create { parent: Some(_) } => "branch",
            Asked::Selected => "selected", Asked::Question => "question", Asked::Rename => "rename",
            Asked::Challenge => "challenge", Asked::Retire => "retire", Asked::Resume => "resume",
            Asked::Prepare => "prepare",
            Asked::Bind => "bind",
            Asked::Reconcile => "reconcile",
            Asked::Finalize => "finalize",
            Asked::Answer => "answer",
        }, "body": body});
    let request_py = match json_py(&request) { Ok(value) => value, Err(error) => return response(422, serde_json::json!({"refused": true, "error": error}), client_closes) };
    let wanted = mentis_record::write::opkeys::digest(&request_py);
    let op = format!("perspective:{}", body.get("op").and_then(Json::as_str).unwrap());
    let root = shared.mirror.brain().to_path_buf();
    let at = now();
    // A prepare may reconcile a prior answer for reuse, and that nested read can still belong to
    // Python. Keep its body beside the other verbs that can return `NotOwned` after validation.
    let defer_drain = matches!(asked,
        Asked::Prepare | Asked::Reconcile | Asked::Finalize | Asked::Answer);
    if !defer_drain { buffer.drain(..length); *still_unread = false; }
    // F2: a job whose reconcile reaches an object reference on a request's asking Turn ends asking
    // for it (`NEEDS_OBJECTS`, nothing written); the engine reads that request's references here,
    // outside any job (as the door's read_artifact does), and the job runs again with them. An
    // exact address names an immutable version, so a reading holds in the next job. Bounded: two
    // reads at most (a prepare's reuse may reach a second request); still asking after that, or a
    // read that fails, forwards as before. A request with no object part costs nothing here.
    let mut objects: Option<crate::objectref::Readings> = None;
    let mut reads = 0;
    let result = loop {
        let (conversation, mid, topic_id, asked, body) =
            (conversation.clone(), mid.clone(), topic_id.clone(), asked.clone(), body.clone());
        let (live_grant, op, wanted, root, given) =
            (live_grant.clone(), op.clone(), wanted.clone(), root.clone(), objects.clone());
        let result = writer.run(move |tx| {
            let actor = one_text(tx, OWNER, &[])?.ok_or_else(|| WriteError::Refused { detail: "this record names no owner".into() })?;
            if one_text(tx, NODE_KIND, &[Param::Text(&conversation)])?.as_deref() != Some("conversation") {
                return Err(WriteError::Refused { detail: "Open the Magnet's own Conversation before creating a Perspective".into() });
            }
            let mut prior = None;
            tx.query(PRIOR_KEY, &[Param::Text(&actor), Param::Text(&op)], &mut |row| {
                let id = text_col(row, 0).unwrap_or_default();
                let detail = text_col(row, 1).and_then(|raw| serde_json::from_str::<Json>(&raw).ok()).unwrap_or(Json::Null);
                prior = Some((id, detail)); Ok(Flow::Stop)
            })?;
            if let Some((first, detail)) = prior {
                if detail.get("digest").and_then(Json::as_str) != Some(&wanted) {
                    return Err(WriteError::Refused { detail: format!("this operation key was already used for a different request; nothing was written. A new occurrence uses a new key ({first})") });
                }
                let mut replay = detail.get("result").and_then(Json::as_object).cloned().unwrap_or_default();
                replay.insert("replayed".into(), Json::Bool(true));
                return Ok(Json::Object(replay));
            }
            if let Asked::Create { parent: Some(parent) } = &asked { topic(tx, &conversation, &mid, parent)?; }
            let mut out = operation(tx, &root, at, &actor, &conversation, &mid,
                topic_id.as_deref(), &asked, &body, live_grant.as_ref(), given.as_ref())?;
            out.as_object_mut().unwrap().insert("brain".into(), body.get("brain").cloned().unwrap());
            let about = out.as_object().unwrap().values().filter_map(|value| value.as_str())
                .filter(|value| value.starts_with("ent-")).take(8).map(Py::str).collect();
            tx.append_act(&ActRecord {
                id: super::door::new_id("opr"), at, actor, act: KEYED.into(),
                about: Some(Py::List(about)), detail: Some(pyjson::dict([
                    ("op", Py::str(&op)), ("digest", Py::str(&wanted)),
                    ("result", json_py(&out).map_err(|detail| WriteError::Unsure { detail })?),
                ])), ..ActRecord::default()
            })?;
            Ok(out)
        });
        let needed = match &result {
            Err(WriteError::Unsure { detail }) if reads < 2 =>
                detail.strip_prefix(super::perspective_grounded::NEEDS_OBJECTS).map(str::to_owned),
            _ => None,
        };
        let Some(request) = needed else { break result; };
        reads += 1;
        let context = shared.context.clone();
        let brain_root = shared.mirror.brain().to_path_buf();
        let read = tokio::task::spawn_blocking(move || {
            let engine = crate::objectref::Engine {
                window: &context.window,
                record: &*context.record,
                class: ReadClass::Foreground,
            };
            crate::objectref::read_reach(&engine, &brain_root, &request)
        }).await;
        match read {
            Ok(Ok(found)) => objects.get_or_insert_with(Default::default).extend(found),
            _ => break result,
        }
    };
    match result {
        Err(WriteError::Unsure { detail })
            if detail.starts_with(super::perspective_grounded::NEEDS_OBJECTS) => Ended::NotOwned,
        Err(WriteError::Unsure { detail }) if detail == super::perspective_grounded::NOT_OWNED => Ended::NotOwned,
        Ok(value) => {
            if defer_drain { buffer.drain(..length); *still_unread = false; }
            response(200, value, client_closes)
        }
        Err(WriteError::WriterLockBusy | WriteError::QueueFull) => {
            if defer_drain { buffer.drain(..length); *still_unread = false; }
            response(503, serde_json::json!({"error": "the record is busy"}), client_closes)
        }
        Err(error) => {
            if defer_drain { buffer.drain(..length); *still_unread = false; }
            let detail = error.to_string();
            response(422, serde_json::from_str(&detail)
                .unwrap_or_else(|_| serde_json::json!({"refused": true, "error": detail})), client_closes)
        },
    }
}

//! Grounded Perspective orchestration that is small enough to move independently.  Binding does
//! not synthesize or dispatch: it proves that an immutable prepared intent was sent as the owner's
//! actual work-reach request, then records that identity in the Magnet Conversation.

use std::collections::HashSet;
use std::path::Path;

use mentis_record::write::{Txn, WriteError};
use mentis_record::{Flow, Param, Row};
use serde_json::{Map, Value as Json};
use sha2::{Digest, Sha256};

use super::perspective;

pub const INTENT_EVENT: &str = "SELECT seq,turn,detail FROM operational \
    INDEXED BY idx_operational_conversation WHERE conversation=?1 AND act='magnet-perspective-event' \
    AND json_extract(detail,'$.magnet')=?2 AND json_extract(detail,'$.perspective')=?3 \
    AND json_extract(detail,'$.event')='prepared' AND turn=?4 ORDER BY seq DESC LIMIT 1";
pub const INTENT_BINDING: &str = "SELECT detail FROM operational \
    INDEXED BY idx_operational_conversation WHERE conversation=?1 AND act='magnet-perspective-event' \
    AND json_extract(detail,'$.magnet')=?2 AND json_extract(detail,'$.perspective')=?3 \
    AND json_extract(detail,'$.event')='bound' AND json_extract(detail,'$.data.intent')=?4 \
    ORDER BY seq DESC LIMIT 1";
pub const ADMISSION: &str = "SELECT family,body FROM entry WHERE id=?1";
pub const REQUEST_ACT: &str =
    "SELECT act,actor,conversation,turn,detail FROM operational WHERE id=?1";
pub const REQUEST_TURN: &str = "SELECT body,attributed_to,written_by FROM entry WHERE id=?1";

fn text(row: &dyn Row, at: usize) -> Option<String> {
    row.value(at).ok()?.text().map(str::to_owned)
}

fn refusal(code: &str, error: &str, extra: Json) -> WriteError {
    let mut value = serde_json::json!({"refused": true, "code": code, "error": error});
    if let (Some(value), Some(extra)) = (value.as_object_mut(), extra.as_object()) {
        value.extend(extra.clone());
    }
    WriteError::Refused {
        detail: value.to_string(),
    }
}

fn unreadable() -> WriteError {
    refusal(
        "intent-unreadable",
        "the durable intent record no longer verifies",
        Json::Null,
    )
}

fn event_row(row: &dyn Row) -> Option<Json> {
    let seq = row.value(0).ok()?.integer()?;
    let turn = text(row, 1)?;
    let mut detail: Map<String, Json> = serde_json::from_str(&text(row, 2)?).ok()?;
    detail.insert("seq".into(), Json::from(seq));
    detail.insert("post".into(), Json::String(turn));
    Some(Json::Object(detail))
}

fn prepared(
    tx: &mut Txn<'_>,
    root: &Path,
    brain: &str,
    conversation: &str,
    mid: &str,
    topic: &str,
    identity: Option<&str>,
) -> Result<(Json, Json), WriteError> {
    let identity = identity.unwrap_or("");
    let mut row = None;
    tx.query(
        INTENT_EVENT,
        &[
            Param::Text(conversation),
            Param::Text(mid),
            Param::Text(topic),
            Param::Text(identity),
        ],
        &mut |found| {
            row = event_row(found);
            Ok(Flow::Stop)
        },
    )?;
    let row = row.ok_or_else(|| {
        refusal(
            "wrong-intent",
            "this is not a prepared immutable intent of this Perspective",
            Json::Null,
        )
    })?;
    let descriptor = row.get("snapshot").ok_or_else(unreadable)?;
    let reference = descriptor
        .get("ref")
        .and_then(Json::as_str)
        .ok_or_else(unreadable)?;
    let mut family = None;
    let mut admission = Json::Null;
    tx.query(ADMISSION, &[Param::Text(reference)], &mut |found| {
        family = text(found, 0);
        admission = text(found, 1)
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or(Json::Null);
        Ok(Flow::Stop)
    })?;
    let digest = admission
        .get("locator")
        .and_then(Json::as_str)
        .and_then(|value| value.strip_prefix("sha256:"))
        .filter(|value| value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .ok_or_else(unreadable)?;
    if family.as_deref() != Some("admission")
        || admission.get("content").and_then(Json::as_str) != Some("held")
        || admission.get("payload_type").and_then(Json::as_str) != Some("application/json")
        || descriptor.get("digest").and_then(Json::as_str) != Some(digest)
        || descriptor.get("media_type").and_then(Json::as_str) != Some("application/json")
    {
        return Err(unreadable());
    }
    let bytes =
        std::fs::read(perspective::artifact_path(root, digest)).map_err(|_| unreadable())?;
    let actual: String = Sha256::digest(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    if descriptor.get("size").and_then(Json::as_u64) != Some(bytes.len() as u64) || actual != digest
    {
        return Err(unreadable());
    }
    let frozen: Json = serde_json::from_slice(&bytes).map_err(|_| unreadable())?;
    if frozen.get("format").and_then(Json::as_str) != Some("mentis.magnet-perspective")
        || frozen.get("version").and_then(Json::as_i64) != Some(1)
        || frozen.get("kind").and_then(Json::as_str) != Some("event")
        || frozen.get("brain").and_then(Json::as_str) != Some(brain)
        || frozen.get("magnet").and_then(Json::as_str) != Some(mid)
        || frozen.get("perspective").and_then(Json::as_str) != Some(topic)
        || frozen.get("event").and_then(Json::as_str) != Some("prepared")
        || frozen.get("data") != row.get("data")
    {
        return Err(unreadable());
    }
    let data = row
        .get("data")
        .and_then(Json::as_object)
        .cloned()
        .ok_or_else(unreadable)?;
    if [
        "question",
        "manifest",
        "records",
        "artifacts",
        "closure",
        "text",
    ]
    .iter()
    .any(|key| !data.contains_key(*key))
    {
        return Err(unreadable());
    }
    Ok((row, Json::Object(data)))
}

pub fn bind(
    tx: &mut Txn<'_>,
    root: &Path,
    at: f64,
    actor: &str,
    conversation: &str,
    mid: &str,
    topic: &str,
    body: &Json,
) -> Result<Json, WriteError> {
    let brain = body.get("brain").and_then(Json::as_str).unwrap_or("");
    let (intent, prepared) = prepared(
        tx,
        root,
        brain,
        conversation,
        mid,
        topic,
        body.get("intent").and_then(Json::as_str),
    )?;
    let identity = intent.get("post").and_then(Json::as_str).unwrap_or("");
    let request = body.get("request").and_then(Json::as_str).unwrap_or("");

    let mut act = None;
    tx.query(REQUEST_ACT, &[Param::Text(request)], &mut |row| {
        act = Some(serde_json::json!({
            "act": text(row, 0), "actor": text(row, 1), "conversation": text(row, 2),
            "turn": text(row, 3),
            "detail": text(row, 4).and_then(|raw| serde_json::from_str::<Json>(&raw).ok())
                .unwrap_or(Json::Null),
        }));
        Ok(Flow::Stop)
    })?;
    let act = act
        .filter(|act| {
            act.get("act").and_then(Json::as_str) == Some("expectation-recorded")
                && act.get("conversation").and_then(Json::as_str) == Some(conversation)
        })
        .ok_or_else(|| {
            refusal(
                "wrong-request",
                "bind the actual recorded request in this Magnet's own Conversation",
                Json::Null,
            )
        })?;

    let mut prior = None;
    tx.query(
        INTENT_BINDING,
        &[
            Param::Text(conversation),
            Param::Text(mid),
            Param::Text(topic),
            Param::Text(identity),
        ],
        &mut |row| {
            prior = text(row, 0)
                .and_then(|raw| serde_json::from_str::<Json>(&raw).ok())
                .and_then(|detail| detail.get("data").cloned());
            Ok(Flow::Stop)
        },
    )?;
    if prior
        .as_ref()
        .and_then(|value| value.get("request"))
        .and_then(Json::as_str)
        .is_some_and(|value| value != request)
    {
        return Err(refusal(
            "intent-already-bound",
            "this intent is already bound to its original request",
            Json::Null,
        ));
    }

    let turn_id = act.get("turn").and_then(Json::as_str).unwrap_or("");
    let mut turn = None;
    tx.query(REQUEST_TURN, &[Param::Text(turn_id)], &mut |row| {
        turn = Some(serde_json::json!({
            "body": text(row, 0).and_then(|raw| serde_json::from_str::<Json>(&raw).ok())
                .unwrap_or(Json::Null),
            "attributed_to": text(row, 1), "written_by": text(row, 2),
        }));
        Ok(Flow::Stop)
    })?;
    let turn = turn
        .filter(|turn| {
            act.get("actor").and_then(Json::as_str) == Some(actor)
                && turn.get("attributed_to").and_then(Json::as_str) == Some(actor)
                && turn
                    .get("written_by")
                    .and_then(Json::as_str)
                    .is_none_or(|written| written == "unattributed-local-request")
        })
        .ok_or_else(|| {
            refusal(
                "wrong-request-author",
                "the actual asking Turn must be the owner's ordinary request",
                Json::Null,
            )
        })?;

    let request_op = format!("perspective-request:{identity}");
    let mut result = Json::Null;
    tx.query(
        perspective::PRIOR_KEY,
        &[Param::Text(actor), Param::Text(&request_op)],
        &mut |row| {
            result = text(row, 1)
                .and_then(|raw| serde_json::from_str::<Json>(&raw).ok())
                .and_then(|detail| detail.get("result").cloned())
                .unwrap_or(Json::Null);
            Ok(Flow::Stop)
        },
    )?;
    let sent_turn = result
        .get("turn")
        .or_else(|| result.get("post"))
        .and_then(Json::as_str);
    let made_request = result
        .get("expectations")
        .and_then(Json::as_array)
        .is_some_and(|values| values.iter().any(|value| value.as_str() == Some(request)));
    if sent_turn != Some(turn_id) || !made_request {
        return Err(refusal(
            "request-key-mismatch",
            "the request does not carry this intent's original send operation key",
            Json::Null,
        ));
    }

    let parts = turn
        .get("body")
        .and_then(|value| value.get("parts"))
        .and_then(Json::as_array)
        .cloned()
        .unwrap_or_default();
    let words = parts
        .iter()
        .filter(|part| part.get("type").and_then(Json::as_str) == Some("text"))
        .map(|part| part.get("text").and_then(Json::as_str).unwrap_or(""))
        .collect::<Vec<_>>()
        .join("\n");
    if !words.starts_with(prepared.get("text").and_then(Json::as_str).unwrap_or("\0")) {
        return Err(refusal(
            "question-mismatch",
            "the actual asking Turn does not begin with the frozen question",
            Json::Null,
        ));
    }
    let attached = parts
        .iter()
        .filter(|part| part.get("type").and_then(Json::as_str) == Some("file"))
        .filter_map(|part| part.get("ref").and_then(Json::as_str))
        .collect::<HashSet<_>>();
    let mut missing = prepared
        .get("artifacts")
        .and_then(Json::as_array)
        .into_iter()
        .flatten()
        .filter_map(|artifact| artifact.get("ref").and_then(Json::as_str))
        .filter(|reference| !attached.contains(reference))
        .map(str::to_owned)
        .collect::<Vec<_>>();
    missing.sort();
    missing.dedup();
    if !missing.is_empty() {
        return Err(refusal(
            "attachments-missing",
            "attach every immutable input as an actual request file part",
            serde_json::json!({"missing": missing}),
        ));
    }
    if act
        .get("detail")
        .and_then(|value| value.get("reach"))
        .and_then(Json::as_str)
        != Some("work")
    {
        return Err(refusal(
            "work-reach-required",
            "Perspective requests must use work reach",
            Json::Null,
        ));
    }

    let data = serde_json::json!({"intent": identity, "request": request, "post": turn_id});
    let event = perspective::event(
        tx,
        root,
        at,
        actor,
        conversation,
        mid,
        brain,
        Some(topic),
        "bound",
        data,
        None,
    )?;
    Ok(serde_json::json!({"intent": identity, "request": request, "post": turn_id, "event": event}))
}

//! Read-only Perspective and standing-summary state. Every history read begins with the Magnet's
//! own Conversation index; freshness uses the same bounded input identities as Python.

use mentis_record::{Flow, Param, ReadClass, ReadScope, Row};
use serde_json::{Map, Value as Json};
use sha2::{Digest, Sha256};

use super::query::Query;
use super::{Ask, Context, Door, Reply, Route};

pub const LIST: Route = Route {
    name: "magnet-perspectives",
    door: Door::FluidGet,
    answer,
};
pub const DETAIL: Route = Route {
    name: "magnet-perspective",
    door: Door::FluidGet,
    answer,
};
pub const HISTORY: Route = Route {
    name: "magnet-perspective-history",
    door: Door::FluidGet,
    answer,
};
pub const INTENT: Route = Route {
    name: "magnet-perspective-intent",
    door: Door::FluidGet,
    answer,
};
pub const CREATE: Route = Route {
    name: "magnet-perspective-create",
    door: Door::FluidPost,
    answer: not_a_get,
};
pub const SELECTED: Route = Route {
    name: "magnet-perspective-selected",
    door: Door::FluidPost,
    answer: not_a_get,
};
pub const WRITE: Route = Route {
    name: "magnet-perspective-write",
    door: Door::FluidPost,
    answer: not_a_get,
};

fn not_a_get(_context: &Context, _ask: &Ask) -> Reply {
    Reply::NotOwned
}

const DISCLOSURE: &str = "Selected evidence is recorded. This Magnet's answers are grounded in its own collection: a run carrying one of its exchanges reads that Magnet's recorded collection batches, the posts of its own Conversation and the references the owner selected, and every other Brain record or acquired source is refused at the door (mentis.magnet.scope). A Perspective answer uses retained evidence; an evolving summary also freezes this Magnet's definition, Conversation and Perspective interpretations, with its cutoff and omissions; no authorization widens them. The owner may authorize one conversation exchange to reach a named outside source, and an answer that reached one says so in its provenance.";

const NODE_KIND: &str = "SELECT def_name FROM entry WHERE id = ?1";
const TOPIC_HOME: &str = "SELECT link_to FROM entry INDEXED BY idx_entry_link_from \
    WHERE link_from = ?1 AND link_relation = 'topic-of' ORDER BY seq LIMIT 1";
const CREATED_PAGE: &str = "SELECT seq, turn, detail FROM operational \
    INDEXED BY idx_operational_conversation WHERE conversation = ?1 AND act = 'magnet-perspective-event' \
    AND json_extract(detail, '$.magnet') = ?2 AND json_extract(detail, '$.event') = 'created' \
    AND seq > ?3 AND seq <= ?4 ORDER BY seq LIMIT ?5";
const EVENT_PAGE: &str = "SELECT seq, turn, detail FROM operational \
    INDEXED BY idx_operational_conversation WHERE conversation = ?1 AND act = 'magnet-perspective-event' \
    AND json_extract(detail, '$.magnet') = ?2 AND json_extract(detail, '$.perspective') = ?3 \
    AND seq > ?4 AND seq <= ?5 ORDER BY seq LIMIT ?6";
const LAST_TOPIC_EVENT: &str = "SELECT seq, turn, detail FROM operational \
    INDEXED BY idx_operational_conversation WHERE conversation = ?1 AND act = 'magnet-perspective-event' \
    AND json_extract(detail, '$.magnet') = ?2 AND json_extract(detail, '$.perspective') = ?3 \
    AND json_extract(detail, '$.event') = ?4 ORDER BY seq DESC LIMIT 1";
const LAST_MAGNET_EVENT: &str = "SELECT seq, turn, detail FROM operational \
    INDEXED BY idx_operational_conversation WHERE conversation = ?1 AND act = 'magnet-perspective-event' \
    AND json_extract(detail, '$.magnet') = ?2 AND json_extract(detail, '$.event') = ?3 \
    ORDER BY seq DESC LIMIT 1";
const TOP_EVENT: &str = "SELECT coalesce(max(seq), 0) FROM operational \
    INDEXED BY idx_operational_conversation WHERE conversation = ?1 AND act = 'magnet-perspective-event' \
    AND json_extract(detail, '$.magnet') = ?2 \
    AND (?3 IS NULL OR json_extract(detail, '$.perspective') = ?3) \
    AND (?4 IS NULL OR json_extract(detail, '$.event') = ?4)";
const TOPIC_COUNT: &str = "SELECT count(*) FROM operational INDEXED BY idx_operational_conversation \
    WHERE conversation = ?1 AND act = 'magnet-perspective-event' \
    AND json_extract(detail, '$.magnet') = ?2 AND json_extract(detail, '$.perspective') = ?3";
const STANDING: &str = "SELECT json_extract(detail, '$.perspective') FROM operational \
    INDEXED BY idx_operational_conversation WHERE conversation = ?1 AND act = 'magnet-perspective-event' \
    AND json_extract(detail, '$.magnet') = ?2 AND json_extract(detail, '$.event') = 'created' \
    AND json_extract(detail, '$.data.standing') IS 1 ORDER BY seq LIMIT 1";
pub(crate) const SUMMARY_RECORD: &str = "WITH RECURSIVE roots AS (\
      SELECT DISTINCT p.id, p.seq FROM entry h JOIN entry p ON p.id=h.link_from \
      WHERE h.link_to=?1 AND h.link_relation='in-conversation' AND p.def_name='contribution' \
        AND NOT EXISTS (SELECT 1 FROM operational e WHERE e.turn=p.id AND +e.act='magnet-perspective-event') \
        AND NOT EXISTS (SELECT 1 FROM operational e WHERE e.turn=p.id AND +e.act='magnet-extracted') \
        AND NOT EXISTS (SELECT 1 FROM operational b INDEXED BY idx_operational_conversation \
          WHERE b.conversation=?1 AND b.act='magnet-perspective-event' \
            AND json_extract(b.detail,'$.magnet')=?2 AND json_extract(b.detail,'$.perspective')=?3 \
            AND json_extract(b.detail,'$.event')='bound' AND (json_extract(b.detail,'$.data.post')=p.id \
              OR EXISTS (SELECT 1 FROM operational a WHERE a.turn=p.id \
                AND a.caused_by=json_extract(b.detail,'$.data.request')) \
              OR EXISTS (SELECT 1 FROM operational a JOIN operational run ON a.caused_by=run.id \
                WHERE +run.act='execution-started' AND run.caused_by=json_extract(b.detail,'$.data.request') \
                  AND (a.turn=p.id OR json_extract(a.detail,'$.reply_turn')=p.id))))\
    ), lineage(root,id,seq) AS (\
      SELECT id,id,seq FROM roots UNION SELECT l.root,n.id,n.seq FROM lineage l \
      JOIN entry s ON s.link_to=l.id AND s.link_relation='supersedes' JOIN entry n ON n.id=s.link_from\
    ) SELECT r.id,r.seq,max(l.seq),count(*) OVER (),max(max(l.seq)) OVER (), \
      max(length(CAST(v.body AS BLOB))) FROM roots r JOIN lineage l ON l.root=r.id \
      JOIN entry v ON v.id=l.id GROUP BY r.id ORDER BY r.seq DESC LIMIT 49";
pub(crate) const SUMMARY_EVENTS: &str = "SELECT coalesce(max(seq),0) FROM operational \
    INDEXED BY idx_operational_conversation WHERE conversation=?1 AND act='magnet-perspective-event' \
    AND json_extract(detail,'$.magnet')=?2 AND json_extract(detail,'$.perspective') != ?3 \
    AND json_extract(detail,'$.event') IN ('created','question','answered','challenged','retired','resumed','rename')";
pub(crate) const LATEST_EXTRACTED: &str = "SELECT detail FROM operational INDEXED BY idx_operational_conversation \
    WHERE conversation=?1 AND act='magnet-extracted' AND json_extract(detail,'$.magnet')=?2 \
    ORDER BY seq DESC LIMIT 1";
pub(crate) const SUMMARY_ANSWERS: &str = "SELECT seq,turn,detail FROM operational e \
    INDEXED BY idx_operational_conversation WHERE conversation=?1 AND act='magnet-perspective-event' \
    AND json_extract(detail,'$.magnet')=?2 AND json_extract(detail,'$.event')='answered' \
    AND json_extract(detail,'$.perspective') != ?3 AND NOT EXISTS (SELECT 1 FROM operational n \
      INDEXED BY idx_operational_conversation WHERE n.conversation=e.conversation AND n.act=e.act \
      AND n.seq>e.seq AND json_extract(n.detail,'$.magnet')=?2 \
      AND json_extract(n.detail,'$.perspective')=json_extract(e.detail,'$.perspective') \
      AND json_extract(n.detail,'$.event')='answered') ORDER BY seq DESC LIMIT 9";
const ADMISSION: &str = "SELECT family, body FROM entry WHERE id = ?1";
const PURGED: &str = "SELECT 1 FROM entry INDEXED BY idx_entry_link_to \
    WHERE link_to = ?1 AND link_relation = 'purged' LIMIT 1";
const INTENT_EVENT: &str = "SELECT seq,turn,detail FROM operational \
    INDEXED BY idx_operational_conversation WHERE conversation=?1 AND act='magnet-perspective-event' \
    AND json_extract(detail,'$.magnet')=?2 AND json_extract(detail,'$.perspective')=?3 \
    AND json_extract(detail,'$.event')='prepared' AND turn=?4 ORDER BY seq DESC LIMIT 1";
const INTENT_BINDING: &str = "SELECT detail FROM operational \
    INDEXED BY idx_operational_conversation WHERE conversation=?1 AND act='magnet-perspective-event' \
    AND json_extract(detail,'$.magnet')=?2 AND json_extract(detail,'$.perspective')=?3 \
    AND json_extract(detail,'$.event')='bound' AND json_extract(detail,'$.data.intent')=?4 \
    ORDER BY seq DESC LIMIT 1";
const INTENT_ANSWERS: &str = "SELECT detail FROM operational \
    INDEXED BY idx_operational_conversation WHERE conversation=?1 AND act='magnet-perspective-event' \
    AND json_extract(detail,'$.magnet')=?2 AND json_extract(detail,'$.perspective')=?3 \
    AND json_extract(detail,'$.event')='answered' AND json_extract(detail,'$.data.intent')=?4 \
    ORDER BY seq LIMIT 101";

pub const STATEMENTS: [&str; 18] = [
    NODE_KIND, TOPIC_HOME, CREATED_PAGE, EVENT_PAGE, LAST_TOPIC_EVENT, LAST_MAGNET_EVENT, TOP_EVENT,
    TOPIC_COUNT, STANDING, SUMMARY_RECORD, SUMMARY_EVENTS, LATEST_EXTRACTED, SUMMARY_ANSWERS,
    ADMISSION, PURGED, INTENT_EVENT, INTENT_BINDING, INTENT_ANSWERS,
];

#[derive(Clone, Debug)]
struct Event {
    seq: i64,
    value: Json,
}

fn sent(status: u16, value: Json) -> Reply {
    Reply::Answer {
        status,
        content_type: "application/json",
        body: serde_json::to_vec(&value).expect("JSON encodes"),
    }
}

fn refused(code: &str, error: &str) -> Reply {
    sent(422, serde_json::json!({"refused": true, "code": code, "error": error}))
}

fn text(row: &dyn Row, at: usize) -> Option<String> {
    row.value(at).ok()?.text().map(str::to_owned)
}

fn integer(row: &dyn Row, at: usize) -> Option<i64> {
    row.value(at).ok()?.integer()
}

fn event(row: &dyn Row) -> Option<Event> {
    let seq = integer(row, 0)?;
    let post = text(row, 1)?;
    let mut detail: Map<String, Json> = serde_json::from_str(&text(row, 2)?).ok()?;
    detail.insert("seq".into(), Json::from(seq));
    detail.insert("post".into(), Json::String(post));
    Some(Event { seq, value: Json::Object(detail) })
}

fn one_event(scope: &mut dyn ReadScope, sql: &'static str, params: &[Param<'_>]) -> Result<Option<Event>, String> {
    let mut found = None;
    scope.query(sql, params, &mut |row| {
        found = event(row);
        Ok(Flow::Stop)
    }).map_err(|error| error.to_string())?;
    Ok(found)
}

fn one_text(scope: &mut dyn ReadScope, sql: &'static str, params: &[Param<'_>]) -> Result<Option<String>, String> {
    let mut found = None;
    scope.query(sql, params, &mut |row| {
        found = text(row, 0);
        Ok(Flow::Stop)
    }).map_err(|error| error.to_string())?;
    Ok(found)
}

fn one_i64(scope: &mut dyn ReadScope, sql: &'static str, params: &[Param<'_>]) -> Result<i64, String> {
    let mut found = 0;
    scope.query(sql, params, &mut |row| {
        found = integer(row, 0).unwrap_or(0);
        Ok(Flow::Stop)
    }).map_err(|error| error.to_string())?;
    Ok(found)
}

fn magnet_id(id: &str) -> bool {
    id.len() > 4 && id.len() <= 64 && id.starts_with("mag-")
        && id[4..].bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn home(context: &Context, scope: &mut dyn ReadScope, mid: &str) -> Result<String, Reply> {
    if !magnet_id(mid) {
        return Err(refused("invalid-magnet", "that is not a Magnet id"));
    }
    let path = context.window.root().join("presentation").join("magnets").join(format!("{mid}.json"));
    let _ = path;
    // `mentis.magnet.read`, the one native check: no definition is `missing-magnet`; one Python
    // calls Unreadable (or only it can read) is Python's to answer.
    let definition: Json = match crate::magnet_scope::read_definition(context.window.root(), mid) {
        crate::magnet_scope::Definition::Config(config) => serde_json::from_str(&config.dumps())
            .map_err(|_| Reply::NotOwned)?,
        crate::magnet_scope::Definition::Missing => {
            return Err(refused("missing-magnet", "this Magnet has no definition"));
        }
        _ => return Err(Reply::NotOwned),
    };
    let conversation = definition.get("conversation").and_then(Json::as_str)
        .ok_or_else(|| refused("conversation-required", "Open the Magnet's own Conversation before creating a Perspective"))?;
    let kind = one_text(scope, NODE_KIND, &[Param::Text(conversation)])
        .map_err(|error| refused("unreadable", &error))?;
    if kind.as_deref() != Some("conversation") {
        return Err(refused("conversation-required", "Open the Magnet's own Conversation before creating a Perspective"));
    }
    Ok(conversation.to_owned())
}

fn topic(scope: &mut dyn ReadScope, conversation: &str, mid: &str, topic: &str) -> Result<Event, Reply> {
    let home = one_text(scope, TOPIC_HOME, &[Param::Text(topic)])
        .map_err(|error| refused("unreadable", &error))?;
    if home.as_deref() != Some(conversation) {
        return Err(refused("wrong-perspective", "this Perspective is not in this Magnet's own Conversation"));
    }
    one_event(scope, LAST_TOPIC_EVENT, &[
        Param::Text(conversation), Param::Text(mid), Param::Text(topic), Param::Text("created")
    ]).map_err(|error| refused("unreadable", &error))?
        .ok_or_else(|| refused("wrong-perspective", "this Topic is not a recorded Perspective of this Magnet"))
}

fn last_topic(scope: &mut dyn ReadScope, conversation: &str, mid: &str, topic: &str, name: &str) -> Result<Option<Event>, Reply> {
    one_event(scope, LAST_TOPIC_EVENT, &[
        Param::Text(conversation), Param::Text(mid), Param::Text(topic), Param::Text(name)
    ]).map_err(|error| refused("unreadable", &error))
}

fn standing(scope: &mut dyn ReadScope, conversation: &str, mid: &str) -> Result<Option<String>, Reply> {
    one_text(scope, STANDING, &[Param::Text(conversation), Param::Text(mid)])
        .map_err(|error| refused("unreadable", &error))
}

fn selected(scope: &mut dyn ReadScope, conversation: &str, mid: &str) -> Result<Json, Reply> {
    Ok(one_event(scope, LAST_MAGNET_EVENT, &[
        Param::Text(conversation), Param::Text(mid), Param::Text("selected")
    ]).map_err(|error| refused("unreadable", &error))?
        .and_then(|row| row.value.get("data")?.get("selected").cloned())
        .unwrap_or(Json::Null))
}

fn state(scope: &mut dyn ReadScope, conversation: &str, mid: &str, topic_id: &str, detail: bool, root: &std::path::Path) -> Result<Json, Reply> {
    let created = topic(scope, conversation, mid, topic_id)?;
    let retired = last_topic(scope, conversation, mid, topic_id, "retired")?;
    let resumed = last_topic(scope, conversation, mid, topic_id, "resumed")?;
    let question = last_topic(scope, conversation, mid, topic_id, "question")?;
    let renamed = last_topic(scope, conversation, mid, topic_id, "rename")?;
    let count = one_i64(scope, TOPIC_COUNT, &[
        Param::Text(conversation), Param::Text(mid), Param::Text(topic_id)
    ]).map_err(|error| refused("unreadable", &error))?;
    let name = renamed.as_ref().unwrap_or(&created).value.get("data")
        .and_then(|data| data.get("name")).cloned().unwrap_or(Json::Null);
    let mut out = serde_json::json!({
        "perspective": topic_id,
        "name": name,
        "retired": retired.as_ref().is_some_and(|ended| resumed.as_ref().is_none_or(|again| ended.seq > again.seq)),
        "question": question.as_ref().and_then(|row| row.value.get("snapshot")).cloned(),
        "events": count,
    }).as_object().cloned().unwrap();
    if detail {
        out.insert("current_question".into(), question.as_ref().map(|row| serde_json::json!({
            "text": row.value.get("data").and_then(|data| data.get("text")).cloned().unwrap_or(Json::Null),
            "revision": row.value.get("snapshot").and_then(|snap| snap.get("ref")).cloned().unwrap_or(Json::Null)
        })).unwrap_or(Json::Null));
        if standing(scope, conversation, mid)?.as_deref() == Some(topic_id) {
            out.insert("freshness".into(), freshness(scope, root, conversation, mid, topic_id)?);
        }
    }
    Ok(Json::Object(out))
}

fn admission_state(scope: &mut dyn ReadScope, root: &std::path::Path, reference: &str) -> Result<(String, Json), Reply> {
    let mut family = None;
    let mut body = Json::Null;
    scope.query(ADMISSION, &[Param::Text(reference)], &mut |row| {
        family = text(row, 0);
        body = text(row, 1).and_then(|raw| serde_json::from_str(&raw).ok()).unwrap_or(Json::Null);
        Ok(Flow::Stop)
    }).map_err(|error| refused("unreadable", &error.to_string()))?;
    if family.as_deref() != Some("admission") {
        return Ok((if family.is_none() { "unknown" } else { "not-an-artifact" }.into(), Json::Null));
    }
    let digest = body.get("locator").and_then(Json::as_str).and_then(|value| value.strip_prefix("sha256:"));
    let mut purged = false;
    scope.query(PURGED, &[Param::Text(reference)], &mut |_row| {
        purged = true;
        Ok(Flow::Stop)
    }).map_err(|error| refused("unreadable", &error.to_string()))?;
    let state = if purged {
        "purged"
    } else if body.get("content").and_then(Json::as_str) != Some("held") {
        "not-held"
    } else if digest.is_some_and(|digest| root.join("artifacts").join("sha256").join(&digest[..2]).join(digest).is_file()) {
        "held"
    } else {
        "held-but-missing"
    };
    Ok((state.into(), digest.map(|value| Json::String(value.into())).unwrap_or(Json::Null)))
}

fn summary_basis(scope: &mut dyn ReadScope, root: &std::path::Path, conversation: &str, mid: &str, standing_topic: &str) -> Result<Json, Reply> {
    let raw = std::fs::read(root.join("presentation").join("magnets").join(format!("{mid}.json")))
        .map_err(|error| refused("context-unreadable", &error.to_string()))?;
    if raw.len() > 8 * 1024 * 1024 {
        return Err(refused("byte-limit", "the definition exceeds the 8 MiB input limit"));
    }
    let mut through = 0;
    let mut total = 0;
    scope.query(SUMMARY_RECORD, &[
        Param::Text(conversation), Param::Text(mid), Param::Text(standing_topic)
    ], &mut |row| {
        total = integer(row, 3).unwrap_or(0);
        through = integer(row, 4).unwrap_or(0);
        Ok(Flow::Stop)
    }).map_err(|error| refused("context-unreadable", &error.to_string()))?;
    let events = one_i64(scope, SUMMARY_EVENTS, &[
        Param::Text(conversation), Param::Text(mid), Param::Text(standing_topic)
    ]).map_err(|error| refused("context-unreadable", &error))?;
    let mut latest = Json::Null;
    scope.query(LATEST_EXTRACTED, &[Param::Text(conversation), Param::Text(mid)], &mut |row| {
        latest = text(row, 0).and_then(|raw| serde_json::from_str(&raw).ok()).unwrap_or(Json::Null);
        Ok(Flow::Stop)
    }).map_err(|error| refused("context-unreadable", &error.to_string()))?;
    let batch = latest.get("artifact").and_then(|value| value.get("ref")).cloned().unwrap_or(Json::Null);
    let mut answer_refs = Vec::new();
    scope.query(SUMMARY_ANSWERS, &[
        Param::Text(conversation), Param::Text(mid), Param::Text(standing_topic)
    ], &mut |row| {
        if answer_refs.len() >= 8 { return Ok(Flow::Stop); }
        let detail: Json = text(row, 2).and_then(|raw| serde_json::from_str(&raw).ok()).unwrap_or(Json::Null);
        let reference = detail.get("data").and_then(|v| v.get("answer")).and_then(|v| v.get("ref"))
            .and_then(Json::as_str).unwrap_or("").to_owned();
        answer_refs.push(reference);
        Ok(Flow::Continue)
    }).map_err(|error| refused("context-unreadable", &error.to_string()))?;
    let mut answers = Vec::new();
    for reference in answer_refs {
        let (state, digest) = admission_state(scope, root, &reference)?;
        answers.push(serde_json::json!([reference, state, digest]));
    }
    let question = last_topic(scope, conversation, mid, standing_topic, "question")?
        .and_then(|row| row.value.get("snapshot")?.get("ref").cloned()).unwrap_or(Json::Null);
    let definition: String = Sha256::digest(&raw).iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(serde_json::json!({
        "version": 1, "definition": definition, "batch": batch, "conversation": conversation,
        "conversation_through": through, "conversation_total": total, "question": question,
        "perspectives_through": events, "answer_states": answers
    }))
}

fn freshness(scope: &mut dyn ReadScope, root: &std::path::Path, conversation: &str, mid: &str, standing_topic: &str) -> Result<Json, Reply> {
    let last = last_topic(scope, conversation, mid, standing_topic, "answered")?;
    let before = last.as_ref().and_then(|row| row.value.get("data"))
        .and_then(|data| data.get("basis")).and_then(|basis| basis.get("summary_context"));
    let current = match summary_basis(scope, root, conversation, mid, standing_topic) {
        Ok(current) => current,
        Err(_) => return Ok(serde_json::json!({"status": "unknown", "reasons": ["context-unreadable"], "current": null})),
    };
    let (status, reasons) = if last.is_none() {
        ("missing", vec![Json::String("no-summary".into())])
    } else if before.and_then(|value| value.get("version")).and_then(Json::as_i64) != Some(1) {
        ("unknown", vec![Json::String("legacy-context-not-recorded".into())])
    } else {
        let before = before.unwrap();
        let reasons = current.as_object().unwrap().iter().filter(|&(key, value)| before.get(key) != Some(value)).map(|(key, _value)| Json::String(key.clone())).collect::<Vec<_>>();
        (if reasons.is_empty() { "current" } else { "stale" }, reasons)
    };
    Ok(serde_json::json!({"status": status, "reasons": reasons, "current": current}))
}

fn artifact_json(
    scope: &mut dyn ReadScope, root: &std::path::Path, descriptor: &Json,
) -> Result<Json, Reply> {
    let reference = descriptor.get("ref").and_then(Json::as_str)
        .ok_or_else(|| refused("intent-unreadable", "the durable intent record no longer verifies"))?;
    let mut family = None;
    let mut body = Json::Null;
    scope.query(ADMISSION, &[Param::Text(reference)], &mut |row| {
        family = text(row, 0);
        body = text(row, 1).and_then(|raw| serde_json::from_str(&raw).ok()).unwrap_or(Json::Null);
        Ok(Flow::Stop)
    }).map_err(|error| refused("intent-unreadable", &error.to_string()))?;
    let digest = body.get("locator").and_then(Json::as_str)
        .and_then(|value| value.strip_prefix("sha256:"))
        .filter(|value| value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .ok_or_else(|| refused("intent-unreadable", "the durable intent record no longer verifies"))?;
    if family.as_deref() != Some("admission") || body.get("content").and_then(Json::as_str) != Some("held")
        || descriptor.get("digest").and_then(Json::as_str) != Some(digest)
        || descriptor.get("media_type").and_then(Json::as_str) != Some("application/json")
        || body.get("payload_type").and_then(Json::as_str) != Some("application/json")
    {
        return Err(refused("intent-unreadable", "the durable intent record no longer verifies"));
    }
    let raw = std::fs::read(root.join("artifacts").join("sha256").join(&digest[..2]).join(digest))
        .map_err(|_| refused("intent-unreadable", "the durable intent record no longer verifies"))?;
    let actual: String = Sha256::digest(&raw).iter().map(|byte| format!("{byte:02x}")).collect();
    if descriptor.get("size").and_then(Json::as_u64) != Some(raw.len() as u64)
        || actual != digest
    {
        return Err(refused("intent-unreadable", "the durable intent record no longer verifies"));
    }
    serde_json::from_slice(&raw)
        .map_err(|_| refused("intent-unreadable", "the durable intent record no longer verifies"))
}

fn prepared(row: &Event, brain: Json, mid: &str, topic_id: &str) -> Result<Json, Reply> {
    let data = row.value.get("data").and_then(Json::as_object)
        .ok_or_else(|| refused("intent-unreadable", "the durable intent record no longer verifies"))?;
    let artifacts = data.get("artifacts").and_then(Json::as_array)
        .ok_or_else(|| refused("intent-unreadable", "the durable intent record no longer verifies"))?;
    let required = ["question", "manifest", "records", "closure", "text"];
    if required.iter().any(|key| !data.contains_key(*key)) {
        return Err(refused("intent-unreadable", "the durable intent record no longer verifies"));
    }
    let parts = artifacts.iter().map(|artifact| serde_json::json!({
        "type": "file", "ref": artifact.get("ref").cloned().unwrap_or(Json::Null),
        "media_type": artifact.get("media_type").cloned().unwrap_or(Json::Null),
        "alt": "Perspective evidence"
    })).collect::<Vec<_>>();
    let mut out = serde_json::json!({
        "intent": row.value.get("post").cloned().unwrap_or(Json::Null), "magnet": mid,
        "perspective": topic_id, "brain": brain, "question": data["question"],
        "manifest": data["manifest"], "records": data["records"], "artifacts": artifacts,
        "closure": data["closure"], "reach": "work",
        "request_op": format!("perspective-request:{}", row.value.get("post").and_then(Json::as_str).unwrap_or("")),
        "text": data["text"], "parts": parts, "disclosure": DISCLOSURE
    }).as_object().cloned().unwrap();
    for key in ["summary_context", "summary_basis", "requestInstructions"] {
        if let Some(value) = data.get(key) { out.insert(key.into(), value.clone()); }
    }
    Ok(Json::Object(out))
}

fn intent_read(
    scope: &mut dyn ReadScope, root: &std::path::Path, conversation: &str, brain: &str,
    mid: &str, topic_id: &str, identity: &str,
) -> Result<Json, Reply> {
    topic(scope, conversation, mid, topic_id)?;
    let row = one_event(scope, INTENT_EVENT, &[
        Param::Text(conversation), Param::Text(mid), Param::Text(topic_id), Param::Text(identity)
    ]).map_err(|error| refused("unreadable", &error))?
        .ok_or_else(|| refused("wrong-intent", "this is not a prepared immutable intent of this Perspective"))?;
    let snapshot = row.value.get("snapshot")
        .ok_or_else(|| refused("intent-unreadable", "the durable intent record no longer verifies"))?;
    let frozen = artifact_json(scope, root, snapshot)?;
    if frozen.get("format").and_then(Json::as_str) != Some("mentis.magnet-perspective")
        || frozen.get("version").and_then(Json::as_i64) != Some(1)
        || frozen.get("kind").and_then(Json::as_str) != Some("event")
        || frozen.get("brain").and_then(Json::as_str) != Some(brain)
        || frozen.get("magnet").and_then(Json::as_str) != Some(mid)
        || frozen.get("perspective").and_then(Json::as_str) != Some(topic_id)
        || frozen.get("event").and_then(Json::as_str) != Some("prepared")
        || frozen.get("data") != row.value.get("data")
    {
        return Err(refused("intent-unreadable", "the durable intent record no longer verifies"));
    }
    let prepared = prepared(&row, frozen.get("brain").cloned().unwrap_or(Json::Null), mid, topic_id)?;
    let mut binding = Json::Null;
    scope.query(INTENT_BINDING, &[
        Param::Text(conversation), Param::Text(mid), Param::Text(topic_id), Param::Text(identity)
    ], &mut |found| {
        binding = text(found, 0).and_then(|raw| serde_json::from_str::<Json>(&raw).ok())
            .and_then(|detail| detail.get("data").cloned()).unwrap_or(Json::Null);
        Ok(Flow::Stop)
    }).map_err(|error| refused("unreadable", &error.to_string()))?;
    let mut answers = Vec::new();
    scope.query(INTENT_ANSWERS, &[
        Param::Text(conversation), Param::Text(mid), Param::Text(topic_id), Param::Text(identity)
    ], &mut |found| {
        if let Some(answer) = text(found, 0).and_then(|raw| serde_json::from_str::<Json>(&raw).ok())
            .and_then(|detail| detail.get("data")?.get("answer").cloned())
        { answers.push(answer); }
        Ok(Flow::Continue)
    }).map_err(|error| refused("unreadable", &error.to_string()))?;
    Ok(serde_json::json!({"brain": brain, "magnet": mid, "perspective": topic_id,
        "grounded_answers": true, "prepared": prepared, "binding": binding, "answers": answers}))
}

fn limit(raw: Option<&str>) -> Result<usize, Reply> {
    let raw = raw.unwrap_or("20");
    let value = raw.parse::<usize>().ok().filter(|value| value.to_string() == raw && (1..=100).contains(value));
    value.ok_or_else(|| refused("invalid-limit", "limit is an integer from 1 to 100"))
}

fn b64url(bytes: &[u8]) -> String {
    crate::front::activate::base64(bytes).replace('+', "-").replace('/', "_").trim_end_matches('=').into()
}

fn unb64url(text: &str) -> Option<Vec<u8>> {
    let mut text = text.replace('-', "+").replace('_', "/");
    text.extend(std::iter::repeat_n('=', (4 - text.len() % 4) % 4));
    let mut out = Vec::new();
    let mut bits = 0u32;
    let mut count = 0u8;
    for byte in text.bytes() {
        if byte == b'=' { break; }
        let value = match byte {
            b'A'..=b'Z' => byte - b'A', b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52, b'+' => 62, b'/' => 63, _ => return None,
        };
        bits = (bits << 6) | u32::from(value);
        count += 6;
        if count >= 8 { count -= 8; out.push((bits >> count) as u8); bits &= (1 << count) - 1; }
    }
    Some(out)
}

fn cursor(brain: &str, mid: &str, topic: Option<&str>, event_name: Option<&str>, raw: Option<&str>, high: i64) -> Result<(i64, i64), Reply> {
    let Some(raw) = raw else { return Ok((0, high)); };
    let invalid = || refused("invalid-cursor", "this history cursor does not belong to this Brain, Magnet and Perspective");
    if raw.len() > 2048 || !raw.starts_with("mp1.") { return Err(invalid()); }
    let value: Json = unb64url(&raw[4..]).and_then(|bytes| serde_json::from_slice(&bytes).ok()).ok_or_else(invalid)?;
    let expected = serde_json::json!([brain, mid, topic, event_name]);
    let values = value.as_array().filter(|values| values.len() == 3).ok_or_else(invalid)?;
    if values[0] != expected { return Err(invalid()); }
    let after = values[1].as_i64().ok_or_else(invalid)?;
    let through = values[2].as_i64().ok_or_else(invalid)?;
    if after < 0 || after > through || through > high { return Err(invalid()); }
    Ok((after, through))
}

fn next(brain: &str, mid: &str, topic: Option<&str>, event_name: Option<&str>, seq: i64, through: i64) -> String {
    let raw = serde_json::to_vec(&serde_json::json!([[brain, mid, topic, event_name], seq, through])).unwrap();
    format!("mp1.{}", b64url(&raw))
}

fn answer(context: &Context, ask: &Ask) -> Reply {
    let Some(query) = Query::parse(&ask.query) else { return Reply::NotOwned; };
    let prefix = "/fluid/api/magnets/";
    let Some(tail) = ask.path.strip_prefix(prefix) else { return Reply::NotOwned; };
    let parts = tail.split('/').collect::<Vec<_>>();
    if parts.len() < 2 || parts[1] != "perspectives" { return Reply::NotOwned; }
    let mid = parts[0];
    let is_intent = parts.len() == 5 && parts[3] == "intents";
    if (!is_intent && parts.len() > 4) || (parts.len() == 4 && parts[3] != "history") {
        return Reply::NotOwned;
    }
    let mut scope = match context.record.read_scope(ReadClass::Foreground) {
        Ok(scope) => scope,
        Err(error) => return refused("unreadable", &error.to_string()),
    };
    let conversation = match home(context, &mut *scope, mid) { Ok(value) => value, Err(reply) => return reply };
    let brain = match crate::front::brain::key(context.window.root(), context.record.as_ref()) {
        Ok(Some(value)) => value, _ => return refused("unreadable", "this Brain has no stable instance identity"),
    };
    let standing_topic = match standing(&mut *scope, &conversation, mid) { Ok(value) => value, Err(reply) => return reply };
    let result = if is_intent {
        intent_read(&mut *scope, context.window.root(), &conversation, &brain,
            mid, parts[2], parts[4])
    } else if parts.len() == 2 {
        let limit = match limit(query.first("limit")) { Ok(value) => value, Err(reply) => return reply };
        let high = match one_i64(&mut *scope, TOP_EVENT, &[
            Param::Text(&conversation), Param::Text(mid), Param::Null, Param::Text("created")
        ]) { Ok(value) => value, Err(error) => return refused("unreadable", &error) };
        let (after, through) = match cursor(&brain, mid, None, Some("created"), query.first("cursor"), high) { Ok(value) => value, Err(reply) => return reply };
        let mut rows = Vec::new();
        if let Err(error) = scope.query(CREATED_PAGE, &[
            Param::Text(&conversation), Param::Text(mid), Param::Integer(after), Param::Integer(through), Param::Integer((limit + 1) as i64)
        ], &mut |row| { if let Some(row) = event(row) { rows.push(row); } Ok(Flow::Continue) }) {
            return refused("unreadable", &error.to_string());
        }
        let mut perspectives = Vec::new();
        for row in rows.iter().take(limit) {
            let Some(topic_id) = row.value.get("perspective").and_then(Json::as_str) else { return Reply::NotOwned; };
            match state(&mut *scope, &conversation, mid, topic_id, false, context.window.root()) {
                Ok(value) => perspectives.push(value), Err(reply) => return reply,
            }
        }
        let next_value = if rows.len() > limit { Json::String(next(&brain, mid, None, Some("created"), rows[limit - 1].seq, through)) } else { Json::Null };
        let selected_value = match selected(&mut *scope, &conversation, mid) { Ok(value) => value, Err(reply) => return reply };
        Ok(serde_json::json!({"magnet": mid, "perspectives": perspectives, "selected": selected_value,
            "brain": brain, "disclosure": DISCLOSURE, "grounded_answers": true,
            "standing": standing_topic, "next": next_value}))
    } else {
        let topic_id = parts[2];
        if parts.len() == 3 {
            let mut value = match state(&mut *scope, &conversation, mid, topic_id, true, context.window.root()) {
                Ok(value) => value.as_object().cloned().unwrap(), Err(reply) => return reply,
            };
            value.insert("magnet".into(), Json::String(mid.into()));
            value.insert("selected".into(), match selected(&mut *scope, &conversation, mid) { Ok(v) => v, Err(reply) => return reply });
            value.insert("brain".into(), Json::String(brain));
            value.insert("disclosure".into(), Json::String(DISCLOSURE.into()));
            value.insert("grounded_answers".into(), Json::Bool(true));
            value.insert("standing".into(), standing_topic.map(Json::String).unwrap_or(Json::Null));
            Ok(Json::Object(value))
        } else {
            if let Err(reply) = topic(&mut *scope, &conversation, mid, topic_id) { return reply; }
            let limit = match limit(query.first("limit")) { Ok(value) => value, Err(reply) => return reply };
            let high = match one_i64(&mut *scope, TOP_EVENT, &[
                Param::Text(&conversation), Param::Text(mid), Param::Text(topic_id), Param::Null
            ]) { Ok(value) => value, Err(error) => return refused("unreadable", &error) };
            let (after, through) = match cursor(&brain, mid, Some(topic_id), None, query.first("cursor"), high) { Ok(value) => value, Err(reply) => return reply };
            let mut rows = Vec::new();
            if let Err(error) = scope.query(EVENT_PAGE, &[
                Param::Text(&conversation), Param::Text(mid), Param::Text(topic_id), Param::Integer(after), Param::Integer(through), Param::Integer((limit + 1) as i64)
            ], &mut |row| { if let Some(row) = event(row) { rows.push(row); } Ok(Flow::Continue) }) {
                return refused("unreadable", &error.to_string());
            }
            let next_value = if rows.len() > limit { Json::String(next(&brain, mid, Some(topic_id), None, rows[limit - 1].seq, through)) } else { Json::Null };
            let mut value = serde_json::json!({"magnet": mid, "perspective": topic_id,
                "events": rows.iter().take(limit).map(|row| row.value.clone()).collect::<Vec<_>>(),
                "next": next_value, "through": through, "brain": brain, "disclosure": DISCLOSURE}).as_object().cloned().unwrap();
            if standing_topic.as_deref() == Some(topic_id) {
                value.insert("freshness".into(), match freshness(&mut *scope, context.window.root(), &conversation, mid, topic_id) { Ok(v) => v, Err(reply) => return reply });
            }
            Ok(Json::Object(value))
        }
    };
    match result { Ok(value) => sent(200, value), Err(reply) => reply }
}

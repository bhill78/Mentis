//! A Magnet's latest retained collection. The bytes are the immutable activation artifact; no live
//! source is consulted and every record lookup is a point read or scoped to the Magnet Conversation.

use std::collections::BTreeMap;

use mentis_ops::magnet::{MagnetDefinition, NotADefinition};
use mentis_ops::{OpError, ReadClass};
use mentis_record::{Flow, Param, ReadScope, Row, Value};
use serde_json::{Map, Value as Json};
use sha2::{Digest, Sha256};

use super::query::{Query, from_read_error};
use super::{Ask, Context, Door, Reply, Route};

pub const ROUTE: Route = Route {
    name: "magnet-collection",
    door: Door::FluidGet,
    answer,
};

const CLAIMED: &str = "SELECT conversation FROM operational INDEXED BY idx_operational_act \
    WHERE act = 'own-conversation-claimed' AND json_extract(detail, '$.magnet') = ?1 ORDER BY seq LIMIT 1";
const LATEST: &str = "SELECT actor, turn, at, about, detail FROM operational \
    INDEXED BY idx_operational_conversation WHERE conversation = ?1 AND act = 'magnet-extracted' \
    AND json_extract(detail, '$.magnet') = ?2 ORDER BY seq DESC LIMIT 1";
const ADMISSION: &str = "SELECT family, body FROM entry WHERE id = ?1";
const PURGED: &str = "SELECT 1 FROM entry INDEXED BY idx_entry_link_to \
    WHERE link_to = ?1 AND link_relation = 'purged' LIMIT 1";

/// The plan guard checks these exact statements. No retained collection read walks the Brain.
pub const STATEMENTS: [&str; 4] = [CLAIMED, LATEST, ADMISSION, PURGED];

const UNREADABLE: &str = "this Magnet's latest retained collection is missing or invalid; no live source was substituted";

fn sent(status: u16, value: Json) -> Reply {
    Reply::Answer {
        status,
        content_type: "application/json",
        body: serde_json::to_vec(&value).expect("a JSON value encodes"),
    }
}

fn unreadable() -> Reply {
    sent(
        422,
        serde_json::json!({"error": UNREADABLE, "kind": "Unreadable", "refused": true}),
    )
}

fn not_found(path: &str) -> Reply {
    sent(
        404,
        serde_json::json!({"error": "no such Fluid surface", "path": path}),
    )
}

fn text(row: &dyn Row, at: usize) -> Option<String> {
    match row.value(at).ok()? {
        Value::Text(bytes) => std::str::from_utf8(bytes).ok().map(str::to_owned),
        _ => None,
    }
}

fn json(row: &dyn Row, at: usize) -> Option<Json> {
    serde_json::from_str(&text(row, at)?).ok()
}

fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn magnet_id(id: &str) -> bool {
    id.len() > 4
        && id.len() <= 64
        && id.starts_with("mag-")
        && id[4..]
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn definition(context: &Context, id: &str) -> Option<(Json, String)> {
    if !magnet_id(id) {
        return None;
    }
    let path = context
        .window
        .root()
        .join("presentation")
        .join("magnets")
        .join(format!("{id}.json"));
    let raw = std::fs::read_to_string(path).ok()?;
    match MagnetDefinition::parse(id, &raw) {
        Ok(_) => {}
        Err(NotADefinition::Malformed(_) | NotADefinition::LaterSchema(_)) => return None,
    }
    let mut value: Json = serde_json::from_str(&raw).ok()?;
    value.as_object_mut()?.remove("schema_version");
    Some((value, raw))
}

#[derive(Debug)]
struct Act {
    actor: String,
    turn: String,
    at: Json,
    about: Json,
    detail: Json,
}

fn one_text(
    scope: &mut dyn ReadScope,
    sql: &'static str,
    value: &str,
) -> Result<Option<String>, OpError> {
    let mut got = None;
    scope.query(sql, &[Param::Text(value)], &mut |row| {
        got = text(row, 0);
        Ok(Flow::Stop)
    })?;
    Ok(got)
}

fn latest(
    scope: &mut dyn ReadScope,
    conversation: &str,
    magnet: &str,
) -> Result<Option<Act>, OpError> {
    let mut got = None;
    scope.query(
        LATEST,
        &[Param::Text(conversation), Param::Text(magnet)],
        &mut |row| {
            let at = match row.value(2)? {
                Value::Integer(value) => Json::from(value),
                Value::Real(value) if value.is_finite() => Json::from(value),
                _ => return Ok(Flow::Stop),
            };
            got = Some(Act {
                actor: text(row, 0).unwrap_or_default(),
                turn: text(row, 1).unwrap_or_default(),
                at,
                about: json(row, 3).unwrap_or(Json::Null),
                detail: json(row, 4).unwrap_or(Json::Null),
            });
            Ok(Flow::Stop)
        },
    )?;
    Ok(got)
}

fn admission(scope: &mut dyn ReadScope, reference: &str) -> Result<Option<Json>, OpError> {
    let mut got = None;
    scope.query(ADMISSION, &[Param::Text(reference)], &mut |row| {
        if text(row, 0).as_deref() == Some("admission") {
            got = json(row, 1);
        }
        Ok(Flow::Stop)
    })?;
    let mut purged = false;
    scope.query(PURGED, &[Param::Text(reference)], &mut |_row| {
        purged = true;
        Ok(Flow::Stop)
    })?;
    Ok((!purged).then_some(got).flatten())
}

fn exact(object: &Json, names: &[&str]) -> bool {
    object.as_object().is_some_and(|object| {
        object.len() == names.len() && names.iter().all(|name| object.contains_key(*name))
    })
}

fn valid_page(magnet: &str, definition: &Json, page: &Json) -> Option<&'static str> {
    if page.get("magnet")?.as_str()? != magnet
        || page.get("mode")?.as_str()? != "page"
        || !page.get("cursor")?.is_string()
        || !page.get("kept")?.is_array()
    {
        return None;
    }
    let configured = definition.get("sources")?.as_array()?;
    let sources = page.get("sources")?.as_array()?;
    if sources.len() != configured.len() {
        return None;
    }
    let mut useful = false;
    let mut complete = page.get("kept")?.as_array()?.is_empty();
    for (said, configured) in sources.iter().zip(configured) {
        if said.get("source") != Some(configured) || !said.get("summary")?.is_null() {
            return None;
        }
        let status = said.get("status")?.as_str()?;
        if !matches!(status, "ok" | "partial" | "busy" | "unavailable") {
            return None;
        }
        let results = said.get("results")?.as_array()?;
        if matches!(status, "busy" | "unavailable") && !results.is_empty() {
            return None;
        }
        complete &= status == "ok";
        useful |= !results.is_empty();
        for result in results {
            if !["kind", "version", "conversation", "author", "at"]
                .iter()
                .all(|field| result.get(*field).is_some())
            {
                return None;
            }
            if configured.get("kind").and_then(Json::as_str) == Some("conversation")
                && result.get("via").and_then(Json::as_str) == Some("home")
                && result.get("conversation") != configured.get("conversation")
            {
                return None;
            }
        }
    }
    useful.then_some(if complete { "complete" } else { "partial" })
}

fn verified(
    root: &std::path::Path,
    magnet: &str,
    current: &Json,
    act: &Act,
    admission: &Json,
) -> Option<(Json, Json, Json)> {
    let detail = act.detail.as_object()?;
    let recorded = detail.get("artifact")?.as_object()?;
    let reference = recorded.get("ref")?.as_str()?;
    let wanted = recorded.get("digest")?.as_str()?;
    let size = recorded.get("size")?.as_u64()?;
    if wanted.len() != 64
        || !wanted
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        || act.actor.is_empty()
        || act.turn.is_empty()
        || detail.get("mode")?.as_str()? != "m1-page"
        || !act
            .about
            .as_array()?
            .iter()
            .any(|value| value.as_str() == Some(reference))
    {
        return None;
    }
    let body = admission.as_object()?;
    let envelope = body.get("envelope")?.as_object()?;
    if body.get("source")?.as_str()? != format!("magnet:{magnet}")
        || body.get("locator")?.as_str()? != format!("sha256:{wanted}")
        || body.get("payload_type")?.as_str()? != "application/json"
        || body.get("content")?.as_str()? != "held"
        || envelope.get("door")?.as_str()? != "magnet-extract"
        || envelope.get("claimed_media_type")?.as_str()? != "application/json"
        || envelope.get("size")?.as_u64()? != size
    {
        return None;
    }
    let path = root
        .join("artifacts")
        .join("sha256")
        .join(&wanted[..2])
        .join(wanted);
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() as u64 != size
        || bytes.len() > crate::front::activate::ARTIFACT_MOST
        || digest(&bytes) != wanted
    {
        return None;
    }
    let artifact: Json = serde_json::from_slice(&bytes).ok()?;
    if !exact(
        &artifact,
        &[
            "format",
            "version",
            "mode",
            "magnet",
            "request",
            "definition",
            "operation",
            "page",
        ],
    ) || artifact.get("format")?.as_str()? != "mentis.magnet-extract"
        || artifact.get("version")?.as_u64()? != 1
        || artifact.get("mode")?.as_str()? != "m1-page"
        || artifact.get("magnet")?.as_str()? != magnet
        || artifact.pointer("/request/author")?.as_str()? != act.actor
    {
        return None;
    }
    let captured = artifact.get("definition")?;
    let raw = captured.get("raw")?.as_str()?;
    let definition_digest = captured.get("sha256")?.as_str()?;
    if digest(raw.as_bytes()) != definition_digest
        || detail.get("definition_sha256")?.as_str()? != definition_digest
    {
        return None;
    }
    let mut parsed: Json = serde_json::from_str(raw).ok()?;
    MagnetDefinition::parse(magnet, raw).ok()?;
    parsed.as_object_mut()?.remove("schema_version");
    if captured.get("value")? != &parsed {
        return None;
    }
    let operation = artifact.get("operation")?;
    let recorded_operation = detail.get("operation")?;
    if operation.get("index")?.as_u64()? != 0
        || operation.get("op")?.as_str()? != "extract"
        || operation.get("mode")?.as_str()? != "m1-page"
        || recorded_operation.get("index") != operation.get("index")
        || recorded_operation.get("name") != operation.get("name")
    {
        return None;
    }
    let page = artifact.get("page")?.clone();
    let state = valid_page(magnet, &parsed, &page)?;
    if detail.get("page")?.get("state")?.as_str()? != state {
        return None;
    }
    let activation = serde_json::json!({
        "post": act.turn,
        "artifact": {"ref": reference, "digest": wanted, "size": size, "media_type": "application/json"},
        "at": act.at.clone(),
        "state": state,
    });
    Some((activation, page, current.clone()))
}

fn canonical(value: &Json) -> Option<Vec<u8>> {
    // `serde_json::Map` is key-sorted without `preserve_order`, matching Python's `sort_keys=True`.
    serde_json::to_vec(value).ok()
}

fn references(activation: &Json, page: &Json) -> Json {
    let Some(batch) = activation.pointer("/artifact/ref").and_then(Json::as_str) else {
        return Json::Object(Map::new());
    };
    let mut rows: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for source in page
        .get("sources")
        .and_then(Json::as_array)
        .into_iter()
        .flatten()
    {
        for row in source
            .get("results")
            .and_then(Json::as_array)
            .into_iter()
            .flatten()
        {
            let Some(id) = row
                .get("id")
                .and_then(Json::as_str)
                .filter(|id| !id.is_empty() && id.len() <= 128)
            else {
                continue;
            };
            let Some(bytes) = canonical(row) else {
                continue;
            };
            rows.entry(id.to_owned()).or_default().push(digest(&bytes));
        }
    }
    let mut answer = Map::new();
    for (id, digests) in rows {
        if let [row_digest] = digests.as_slice() {
            answer.insert(
                id.clone(),
                serde_json::json!({"kind": "collected_item", "ref": id, "version": batch, "digest": row_digest}),
            );
        }
    }
    Json::Object(answer)
}

fn answer(context: &Context, ask: &Ask) -> Reply {
    let Some(query) = Query::parse(&ask.query) else {
        return Reply::NotOwned;
    };
    // Explicit historical selection, history and new-item diff move in the next bounded parts.
    if query.first("batch").is_some()
        || query.first("digest").is_some()
        || Query::sent_blank(&ask.query, "batch")
        || Query::sent_blank(&ask.query, "digest")
    {
        return Reply::NotOwned;
    }
    let Some(id) = ask
        .path
        .strip_prefix("/fluid/api/magnets/")
        .and_then(|rest| rest.strip_suffix("/collection"))
    else {
        return Reply::NotOwned;
    };
    let Some((config, _raw)) = definition(context, id) else {
        return not_found(&ask.path);
    };
    let mut scope = match context.record.read_scope(ReadClass::Background) {
        Ok(scope) => scope,
        Err(error) => return from_read_error(OpError::Record(error)),
    };
    let conversation = match config.get("conversation").and_then(Json::as_str) {
        Some(conversation) => Some(conversation.to_owned()),
        None => match one_text(&mut *scope, CLAIMED, id) {
            Ok(conversation) => conversation,
            Err(error) => return from_read_error(error),
        },
    };
    let Some(conversation) = conversation else {
        return sent(
            200,
            serde_json::json!({"magnet": id, "config": config, "activation": null, "page": null, "references": {}}),
        );
    };
    let act = match latest(&mut *scope, &conversation, id) {
        Ok(act) => act,
        Err(error) => return from_read_error(error),
    };
    let Some(act) = act else {
        return sent(
            200,
            serde_json::json!({"magnet": id, "config": config, "activation": null, "page": null, "references": {}}),
        );
    };
    let Some(reference) = act.detail.pointer("/artifact/ref").and_then(Json::as_str) else {
        return unreadable();
    };
    let admission = match admission(&mut *scope, reference) {
        Ok(Some(admission)) => admission,
        Ok(None) => return unreadable(),
        Err(error) => return from_read_error(error),
    };
    let Some((activation, page, config)) =
        verified(context.window.root(), id, &config, &act, &admission)
    else {
        return unreadable();
    };
    let references = references(&activation, &page);
    sent(
        200,
        serde_json::json!({"magnet": id, "config": config, "activation": activation, "page": page, "references": references}),
    )
}

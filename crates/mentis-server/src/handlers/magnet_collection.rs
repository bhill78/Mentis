//! A Magnet's latest retained collection. The bytes are the immutable activation artifact; no live
//! source is consulted and every record lookup is a point read or scoped to the Magnet Conversation.

use std::collections::{BTreeMap, HashSet};

use mentis_ops::magnet::{MagnetDefinition, NotADefinition};
use mentis_ops::{OpError, ReadClass};
use mentis_record::{Flow, Param, ReadScope, Row, Value};
use serde_json::{Map, Value as Json};
use sha2::{Digest, Sha256};

use super::query::{Query, bad_request, from_read_error};
use super::{Ask, Context, Door, Reply, Route};

pub const ROUTE: Route = Route {
    name: "magnet-collection",
    door: Door::FluidGet,
    answer,
};
pub const HISTORY_ROUTE: Route = Route {
    name: "magnet-collection-history",
    door: Door::FluidGet,
    answer,
};
pub const NEW_ROUTE: Route = Route {
    name: "magnet-collection-new",
    door: Door::FluidGet,
    answer,
};

const CLAIMED: &str = "SELECT conversation FROM operational INDEXED BY idx_operational_act \
    WHERE act = 'own-conversation-claimed' AND json_extract(detail, '$.magnet') = ?1 ORDER BY seq LIMIT 1";
const LATEST: &str = "SELECT actor, turn, at, about, detail, seq FROM operational \
    INDEXED BY idx_operational_conversation WHERE conversation = ?1 AND act = 'magnet-extracted' \
    AND json_extract(detail, '$.magnet') = ?2 ORDER BY seq DESC LIMIT 1";
const SELECTED: &str = "SELECT actor, turn, at, about, detail, seq FROM operational \
    INDEXED BY idx_operational_conversation WHERE conversation = ?1 AND act = 'magnet-extracted' \
    AND json_extract(detail, '$.magnet') = ?2 AND EXISTS \
    (SELECT 1 FROM json_each(about) WHERE value = ?3) ORDER BY seq DESC LIMIT 1";
const HISTORY: &str = "SELECT actor, turn, at, about, detail, seq FROM operational \
    INDEXED BY idx_operational_conversation WHERE conversation = ?1 AND act = 'magnet-extracted' \
    AND json_extract(detail, '$.magnet') = ?2 AND seq <= ?3 AND seq < ?4 \
    ORDER BY seq DESC LIMIT ?5";
const ADMISSION: &str = "SELECT family, body FROM entry WHERE id = ?1";
const PURGED: &str = "SELECT 1 FROM entry INDEXED BY idx_entry_link_to \
    WHERE link_to = ?1 AND link_relation = 'purged' LIMIT 1";

/// The plan guard checks these exact statements. No retained collection read walks the Brain.
pub const STATEMENTS: [&str; 6] = [CLAIMED, LATEST, SELECTED, HISTORY, ADMISSION, PURGED];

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

/// What `collection._config` says: the config, `NotFound` (404), or `Unreadable` (422, in its
/// words), through the one native read of a definition.
enum Config {
    Found(Json, String),
    Missing,
    Unreadable(String),
    /// Only Python can say (not an id, or a file only it reads).
    Python,
}

fn definition(context: &Context, id: &str) -> Config {
    use crate::magnet_scope::{Definition, read_definition_bytes};
    if !magnet_id(id) {
        return Config::Python;
    }
    let (read, raw) = read_definition_bytes(context.window.root(), id);
    match read {
        Definition::Config(config) => match serde_json::from_str::<Json>(&config.dumps()) {
            Ok(value) => Config::Found(value, String::from_utf8_lossy(&raw).into_owned()),
            Err(_) => Config::Python,
        },
        Definition::Missing => Config::Missing,
        Definition::Unreadable(words) => Config::Unreadable(words),
        Definition::NotAnId | Definition::OnlyPython => Config::Python,
    }
}

#[derive(Debug)]
pub(crate) struct Act {
    actor: String,
    turn: String,
    at: Json,
    about: Json,
    pub(crate) detail: Json,
    seq: i64,
}

/// `collection.member`'s batch read: this Magnet's newest recorded extract about `batch`, in its
/// own Conversation (the act only; whether it is that batch's is the caller's check).
pub(crate) fn recorded_extract(
    scope: &mut dyn ReadScope,
    conversation: &str,
    magnet: &str,
    batch: &str,
) -> Result<Option<Act>, OpError> {
    selected(scope, conversation, magnet, batch)
}

/// `references(*_retained(st, mid, act)).get(row)["digest"]`: the selected row's identity in the
/// verified batch, or `None` where the batch doesn't verify (`UnreadableCollection`) or offers
/// that row no identity.
pub(crate) fn row_identity(
    root: &std::path::Path,
    scope: &mut dyn ReadScope,
    magnet: &str,
    act: &Act,
    row: &str,
) -> Result<Option<String>, OpError> {
    let Some(reference) = act.detail.pointer("/artifact/ref").and_then(Json::as_str) else {
        return Ok(None);
    };
    let Some(admission) = admission(scope, reference)? else {
        return Ok(None);
    };
    let Some((activation, page)) = verified(root, magnet, act, &admission) else {
        return Ok(None);
    };
    Ok(references(&activation, &page)
        .get(row)
        .and_then(|got| got.get("digest"))
        .and_then(Json::as_str)
        .map(str::to_owned))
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
                seq: row.value(5)?.integer().unwrap_or(0),
            });
            Ok(Flow::Stop)
        },
    )?;
    Ok(got)
}

fn selected(
    scope: &mut dyn ReadScope,
    conversation: &str,
    magnet: &str,
    batch: &str,
) -> Result<Option<Act>, OpError> {
    let mut got = None;
    scope.query(
        SELECTED,
        &[
            Param::Text(conversation),
            Param::Text(magnet),
            Param::Text(batch),
        ],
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
                seq: row.value(5)?.integer().unwrap_or(0),
            });
            Ok(Flow::Stop)
        },
    )?;
    Ok(got)
}

fn history_rows(
    scope: &mut dyn ReadScope,
    conversation: &str,
    magnet: &str,
    upper: i64,
    before: i64,
    limit: i64,
) -> Result<Vec<Act>, OpError> {
    let mut got = Vec::new();
    scope.query(
        HISTORY,
        &[
            Param::Text(conversation),
            Param::Text(magnet),
            Param::Integer(upper),
            Param::Integer(before),
            Param::Integer(limit),
        ],
        &mut |row| {
            let at = match row.value(2)? {
                Value::Integer(value) => Json::from(value),
                Value::Real(value) if value.is_finite() => Json::from(value),
                _ => return Ok(Flow::Continue),
            };
            got.push(Act {
                actor: text(row, 0).unwrap_or_default(),
                turn: text(row, 1).unwrap_or_default(),
                at,
                about: json(row, 3).unwrap_or(Json::Null),
                detail: json(row, 4).unwrap_or(Json::Null),
                seq: row.value(5)?.integer().unwrap_or(0),
            });
            Ok(Flow::Continue)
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
    act: &Act,
    admission: &Json,
) -> Option<(Json, Json)> {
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
    Some((activation, page))
}

/// Verify one retained batch with the same parser and identity checks as the collection surface.
/// Perspective input closure supplies the already-scoped record row and Admission body so it does
/// not need a second implementation of the Magnet artifact format.
#[allow(clippy::too_many_arguments)]
pub(crate) fn verify_batch(
    root: &std::path::Path,
    magnet: &str,
    actor: String,
    turn: String,
    at: Json,
    about: Json,
    detail: Json,
    admission: &Json,
) -> bool {
    verified(
        root,
        magnet,
        &Act {
            actor,
            turn,
            at,
            about,
            detail,
            seq: 0,
        },
        admission,
    )
    .is_some()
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

fn retained(
    context: &Context,
    scope: &mut dyn ReadScope,
    magnet: &str,
    act: &Act,
) -> Result<(Json, Json), Reply> {
    let Some(reference) = act.detail.pointer("/artifact/ref").and_then(Json::as_str) else {
        return Err(unreadable());
    };
    let admission = match admission(scope, reference) {
        Ok(Some(admission)) => admission,
        Ok(None) => return Err(unreadable()),
        Err(error) => return Err(from_read_error(error)),
    };
    verified(context.window.root(), magnet, act, &admission).ok_or_else(unreadable)
}

fn conversation(
    scope: &mut dyn ReadScope,
    config: &Json,
    magnet: &str,
) -> Result<Option<String>, Reply> {
    match config.get("conversation").and_then(Json::as_str) {
        Some(conversation) => Ok(Some(conversation.to_owned())),
        None => one_text(scope, CLAIMED, magnet).map_err(from_read_error),
    }
}

fn valid_batch(value: &str) -> bool {
    value.len() == 16
        && value.starts_with("adm-")
        && value[4..]
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

fn valid_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

fn latest_answer(
    context: &Context,
    ask: &Ask,
    query: &Query,
    id: &str,
    config: Json,
    scope: &mut dyn ReadScope,
    conversation: Option<String>,
) -> Reply {
    let batch = query.first("batch");
    let wanted = query.first("digest");
    let blank = Query::sent_blank(&ask.query, "batch") || Query::sent_blank(&ask.query, "digest");
    if blank
        || batch.is_some() != wanted.is_some()
        || batch.is_some_and(|batch| !valid_batch(batch))
        || wanted.is_some_and(|digest| !valid_digest(digest))
    {
        return bad_request("historical collection needs batch=<adm-ref> and digest=<SHA-256>");
    }
    let Some(conversation) = conversation else {
        return if batch.is_some() {
            not_found(&ask.path)
        } else {
            sent(
                200,
                serde_json::json!({"magnet": id, "config": config, "activation": null, "page": null, "references": {}}),
            )
        };
    };
    let act = match batch {
        Some(batch) => selected(scope, &conversation, id, batch),
        None => latest(scope, &conversation, id),
    };
    let act = match act {
        Ok(Some(act)) => act,
        Ok(None) if batch.is_some() => return not_found(&ask.path),
        Ok(None) => {
            return sent(
                200,
                serde_json::json!({"magnet": id, "config": config, "activation": null, "page": null, "references": {}}),
            );
        }
        Err(error) => return from_read_error(error),
    };
    if let Some(batch) = batch
        && act.detail.pointer("/artifact/ref").and_then(Json::as_str) != Some(batch)
    {
        return not_found(&ask.path);
    }
    if let Some(wanted) = wanted
        && act
            .detail
            .pointer("/artifact/digest")
            .and_then(Json::as_str)
            != Some(wanted)
    {
        return sent(
            422,
            serde_json::json!({"error": "the requested digest does not match this recorded collection", "kind": "Unreadable", "refused": true}),
        );
    }
    let (activation, page) = match retained(context, scope, id, &act) {
        Ok(retained) => retained,
        Err(reply) => return reply,
    };
    let references = references(&activation, &page);
    sent(
        200,
        serde_json::json!({"magnet": id, "config": config, "activation": activation, "page": page, "references": references}),
    )
}

fn history_answer(
    context: &Context,
    query: &Query,
    id: &str,
    scope: &mut dyn ReadScope,
    conversation: Option<String>,
) -> Reply {
    let limit = match query.first("limit").unwrap_or("20") {
        raw if !raw.is_empty()
            && raw.len() <= 2
            && raw.bytes().all(|byte| byte.is_ascii_digit()) =>
        {
            raw.parse::<i64>().unwrap_or(0)
        }
        _ => 0,
    };
    if !(1..=20).contains(&limit) {
        return bad_request("history limit is 1..20");
    }
    let position = scope.position().operational;
    let (upper, before) = match query.first("cursor") {
        None => {
            let Ok(upper) = i64::try_from(position) else {
                return bad_request("that collection history cursor is out of range");
            };
            let Some(before) = upper.checked_add(1) else {
                return bad_request("that collection history cursor is out of range");
            };
            (upper, before)
        }
        Some(cursor) => {
            let fields: Vec<&str> = cursor.split('.').collect();
            let valid = match fields.as_slice() {
                ["mc1", magnet, upper, before] => {
                    *magnet == id
                        && !upper.is_empty()
                        && upper.len() <= 20
                        && upper.bytes().all(|byte| byte.is_ascii_digit())
                        && !before.is_empty()
                        && before.len() <= 20
                        && before.bytes().all(|byte| byte.is_ascii_digit())
                }
                _ => false,
            };
            if !valid {
                return bad_request("that is not this Magnet's collection history cursor");
            }
            let upper = fields[2].parse::<i64>().unwrap_or(-1);
            let before = fields[3].parse::<i64>().unwrap_or(-1);
            if before <= 0 || before > upper.saturating_add(1) || upper == i64::MAX {
                return bad_request("that collection history cursor is out of range");
            }
            (upper, before)
        }
    };
    let Some(conversation) = conversation else {
        return sent(
            200,
            serde_json::json!({"magnet": id, "batches": [], "next": null}),
        );
    };
    let rows = match history_rows(scope, &conversation, id, upper, before, limit + 1) {
        Ok(rows) => rows,
        Err(error) => return from_read_error(error),
    };
    let mut batches = Vec::new();
    for act in rows.iter().take(limit as usize) {
        match retained(context, scope, id, act) {
            Ok((activation, _page)) => batches.push(activation),
            Err(reply) => return reply,
        }
    }
    let next = (rows.len() > limit as usize)
        .then(|| format!("mc1.{id}.{upper}.{}", rows[limit as usize - 1].seq));
    sent(
        200,
        serde_json::json!({"magnet": id, "batches": batches, "next": next}),
    )
}

fn digest_set(references: &Json) -> HashSet<String> {
    references
        .as_object()
        .into_iter()
        .flat_map(|references| references.values())
        .filter_map(|reference| {
            reference
                .get("digest")
                .and_then(Json::as_str)
                .map(str::to_owned)
        })
        .collect()
}

fn new_answer(
    context: &Context,
    ask: &Ask,
    query: &Query,
    id: &str,
    scope: &mut dyn ReadScope,
    conversation: Option<String>,
) -> Reply {
    let Some(since) = query.first("since").filter(|since| valid_batch(since)) else {
        return bad_request("since=<adm-ref> names the collection batch last shown");
    };
    let Some(conversation) = conversation else {
        return not_found(&ask.path);
    };
    let latest = match latest(scope, &conversation, id) {
        Ok(Some(act)) => act,
        Ok(None) => return not_found(&ask.path),
        Err(error) => return from_read_error(error),
    };
    let (activation, page) = match retained(context, scope, id, &latest) {
        Ok(retained) => retained,
        Err(reply) => return reply,
    };
    let current = references(&activation, &page);
    let Some(batch) = activation.pointer("/artifact/ref").and_then(Json::as_str) else {
        return unreadable();
    };
    let earlier = if since == batch {
        digest_set(&current)
    } else {
        let earlier = match selected(scope, &conversation, id, since) {
            Ok(Some(act))
                if act.detail.pointer("/artifact/ref").and_then(Json::as_str) == Some(since) =>
            {
                act
            }
            Ok(_) => return not_found(&ask.path),
            Err(error) => return from_read_error(error),
        };
        let (activation, page) = match retained(context, scope, id, &earlier) {
            Ok(retained) => retained,
            Err(reply) => return reply,
        };
        digest_set(&references(&activation, &page))
    };
    let mut new = Vec::new();
    if let Some(references) = current.as_object() {
        for (id, reference) in references {
            if reference
                .get("digest")
                .and_then(Json::as_str)
                .is_some_and(|digest| !earlier.contains(digest))
            {
                new.push(id.clone());
            }
        }
    }
    sent(
        200,
        serde_json::json!({"magnet": id, "batch": batch, "new_count": new.len(), "new": new}),
    )
}

fn answer(context: &Context, ask: &Ask) -> Reply {
    let Some(query) = Query::parse(&ask.query) else {
        return Reply::NotOwned;
    };
    let Some(rest) = ask.path.strip_prefix("/fluid/api/magnets/") else {
        return Reply::NotOwned;
    };
    let (id, route) = if let Some(id) = rest.strip_suffix("/collection/history") {
        (id, "history")
    } else if let Some(id) = rest.strip_suffix("/collection/new") {
        (id, "new")
    } else if let Some(id) = rest.strip_suffix("/collection") {
        (id, "latest")
    } else {
        return Reply::NotOwned;
    };
    let (config, _raw) = match definition(context, id) {
        Config::Found(config, raw) => (config, raw),
        Config::Missing => return not_found(&ask.path),
        Config::Unreadable(words) => {
            return sent(
                422,
                serde_json::json!({"error": words, "kind": "Unreadable", "refused": true}),
            );
        }
        Config::Python => return Reply::NotOwned,
    };
    let mut scope = match context.record.read_scope(ReadClass::Background) {
        Ok(scope) => scope,
        Err(error) => return from_read_error(OpError::Record(error)),
    };
    let conversation = match conversation(&mut *scope, &config, id) {
        Ok(conversation) => conversation,
        Err(reply) => return reply,
    };
    match route {
        "latest" => latest_answer(context, ask, &query, id, config, &mut *scope, conversation),
        "history" => history_answer(context, &query, id, &mut *scope, conversation),
        "new" => new_answer(context, ask, &query, id, &mut *scope, conversation),
        _ => unreachable!(),
    }
}

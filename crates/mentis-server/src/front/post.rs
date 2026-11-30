//! The post door without Python: the ordinary plain-text Record-only post, and the post that asks
//! an agent for new work (`crate::agent_post`), which is handed to native dispatch once it is
//! durable.
//!
//! These are deliberately exact post shapes. Rich parts, choices, continuations and the other
//! work actions remain with the compatibility owner until their complete transactions move. A
//! no-Python build reports those shapes as an unavailable capability; it never sends them to a
//! dead upstream. An agent is asked here only where native dispatch owns the run, and, while
//! Python is attached, only when `MENTIS_RUST_WRITES` names `posting`.

use std::time::{SystemTime, UNIX_EPOCH};

use mentis_ops::window::reads::change_cursor;
use mentis_record::pyjson::{self, Py, dict};
use mentis_record::write::{ActRecord, EntryRecord, Txn, WriteError, Writer};
use mentis_record::{Flow, Param, Position};
use serde_json::{Map, Value as Json};
use tokio::net::TcpStream;

use super::Shared;
use super::answers::{self, Written};
use super::door::{self, read_body};
use super::grants::BODY_LOOK;
use super::head::Head;
use crate::agent_post::{self, Decision};

const PATH: &str = "/fluid/api/posts";
/// The `MENTIS_RUST_WRITES` family that opts a front with Python attached into agent posts.
const FAMILY: &str = "posting";
const UNATTRIBUTED: &str = "unattributed-local-request";
const KEYED: &str = "operation-keyed";
const PRIOR_KEY: &str = "SELECT id, detail FROM operational INDEXED BY idx_operational_actor \
    WHERE actor = ?1 AND act = 'operation-keyed' AND json_extract(detail, '$.op') = ?2 ORDER BY seq";
const DEFINITION: &str = "SELECT def_version, body FROM entry WHERE family = 'definition' AND def_name = ?1 \
    ORDER BY def_version DESC, seq LIMIT 1";
const CURRENT_KIND: &str = "SELECT 1 FROM entry e WHERE e.id = ?1 AND e.family = 'entry' \
    AND e.def_name = ?2 AND e.link_relation IS NULL AND NOT EXISTS (SELECT 1 FROM entry s \
    WHERE s.link_from = e.id AND s.link_relation = 'supersedes') LIMIT 1";
const CLAIMED: &str = "SELECT 1 FROM operational INDEXED BY idx_operational_conversation \
    WHERE conversation = ?1 AND act = 'own-conversation-claimed' \
    AND json_extract(detail, '$.magnet') IS NOT NULL LIMIT 1";
const ROUTED: &str = "SELECT 1 FROM operational INDEXED BY idx_operational_conversation \
    WHERE conversation = ?1 AND act = 'agent-request-routed' \
    AND json_extract(detail, '$.own[0]') = 'magnet' LIMIT 1";
const REPLY_IS_HERE: &str = "SELECT 1 FROM entry e JOIN entry h ON h.link_from = e.id \
    AND h.link_relation = 'in-conversation' WHERE e.id = ?1 AND e.family = 'entry' \
    AND e.def_name = 'contribution' AND e.link_relation IS NULL AND h.link_to = ?2 LIMIT 1";
const ENTRY_POSITION: &str = "SELECT COALESCE(MAX(seq), 0) FROM entry";
const OPERATIONAL_POSITION: &str = "SELECT COALESCE(MAX(seq), 0) FROM operational";
const DELIVERY_POSITION: &str = "SELECT COALESCE(MAX(seq), 0) FROM delivery";
const HOME_NAME: &str = "SELECT body FROM entry WHERE id = ?1 LIMIT 1";
const NUMBER: &str = "WITH members AS (SELECT DISTINCT e.id, e.recorded_at, e.seq FROM entry h \
    JOIN entry e ON e.id = h.link_from WHERE h.link_to = ?1 AND h.link_relation = 'in-conversation' \
    AND e.family = 'entry' AND e.def_name = 'contribution' AND e.link_relation IS NULL), \
    numbered AS (SELECT id, ROW_NUMBER() OVER (ORDER BY recorded_at, seq) AS n FROM members) \
    SELECT n FROM numbered WHERE id = ?2";

/// Every read in the transaction, registered with the door's EXPLAIN-plan guard.
pub const STATEMENTS: [&str; 11] = [
    PRIOR_KEY,
    DEFINITION,
    CURRENT_KIND,
    CLAIMED,
    ROUTED,
    REPLY_IS_HERE,
    ENTRY_POSITION,
    OPERATIONAL_POSITION,
    DELIVERY_POSITION,
    HOME_NAME,
    NUMBER,
];

pub enum Ended {
    Answered(Written),
    ClientGone,
    NotOwned,
}

#[derive(Clone)]
struct Asked {
    conversation: String,
    author: String,
    text: String,
    replies_to: Option<String>,
    op: Option<String>,
    request: Py,
}

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |elapsed| elapsed.as_secs_f64())
}

fn refused(detail: impl Into<String>) -> WriteError {
    WriteError::Refused {
        detail: detail.into(),
    }
}

fn json_py(value: &Json) -> Result<Py, String> {
    match value {
        Json::Null => Ok(Py::None),
        Json::Bool(value) => Ok(Py::Bool(*value)),
        Json::Number(value) if value.is_i64() => Ok(Py::Int(value.to_string())),
        Json::Number(value) if value.is_u64() => Ok(Py::Int(value.to_string())),
        Json::Number(value) => value
            .as_f64()
            .map(Py::Float)
            .ok_or_else(|| "a JSON number is not finite".into()),
        Json::String(value) => Ok(Py::Str(value.clone())),
        Json::Array(values) => values
            .iter()
            .map(json_py)
            .collect::<Result<Vec<_>, _>>()
            .map(Py::List),
        Json::Object(values) => values
            .iter()
            .map(|(key, value)| Ok((key.clone(), json_py(value)?)))
            .collect::<Result<Vec<_>, String>>()
            .map(Py::Dict),
    }
}

fn asked(value: &Json) -> Option<Asked> {
    let object = value.as_object()?;
    let allowed = [
        "conversation",
        "author",
        "text",
        "action",
        "replies_to",
        "op",
    ];
    if object.keys().any(|key| !allowed.contains(&key.as_str()))
        || object.get("action").and_then(Json::as_str) != Some("record-only")
    {
        return None;
    }
    let text = object.get("text")?.as_str()?.to_owned();
    if text.trim().is_empty() {
        return None;
    }
    let conversation = object.get("conversation")?.as_str()?.trim().to_owned();
    let author = object.get("author")?.as_str()?.trim().to_owned();
    if conversation.is_empty() || author.is_empty() {
        return None;
    }
    let replies_to = match object.get("replies_to") {
        None | Some(Json::Null) => None,
        Some(Json::String(value)) if !value.trim().is_empty() => Some(value.clone()),
        _ => return None,
    };
    let op = match object.get("op") {
        None | Some(Json::Null) => None,
        Some(Json::String(value)) if !value.trim().is_empty() && value.chars().count() <= 200 => {
            Some(value.clone())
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
        conversation,
        author,
        text,
        replies_to,
        op,
        request: json_py(&Json::Object(keyed)).ok()?,
    })
}

fn text_column(
    row: &dyn mentis_record::Row,
    at: usize,
) -> Result<Option<String>, mentis_record::RecordError> {
    Ok(row.value(at)?.text().map(str::to_owned))
}

fn definition(tx: &mut Txn<'_>, name: &str) -> Result<(i64, Py), WriteError> {
    let mut definition = None;
    tx.query(DEFINITION, &[Param::Text(name)], &mut |row| {
        definition = row
            .value(0)?
            .integer()
            .zip(row.value(1)?.text().and_then(pyjson::loads));
        Ok(Flow::Stop)
    })?;
    definition.ok_or_else(|| refused(format!("the record has no readable {name} definition")))
}

fn current_kind(tx: &mut Txn<'_>, id: &str, kind: &str) -> Result<bool, WriteError> {
    let mut found = false;
    tx.query(
        CURRENT_KIND,
        &[Param::Text(id), Param::Text(kind)],
        &mut |_| {
            found = true;
            Ok(Flow::Stop)
        },
    )?;
    Ok(found)
}

fn magnet_owned(tx: &mut Txn<'_>, conversation: &str) -> Result<bool, WriteError> {
    for sql in [CLAIMED, ROUTED] {
        let mut found = false;
        tx.query(sql, &[Param::Text(conversation)], &mut |_| {
            found = true;
            Ok(Flow::Stop)
        })?;
        if found {
            return Ok(true);
        }
    }
    Ok(false)
}

fn reply_is_here(tx: &mut Txn<'_>, reply: &str, conversation: &str) -> Result<bool, WriteError> {
    let mut found = false;
    tx.query(
        REPLY_IS_HERE,
        &[Param::Text(reply), Param::Text(conversation)],
        &mut |_| {
            found = true;
            Ok(Flow::Stop)
        },
    )?;
    Ok(found)
}

fn append_link(
    tx: &mut Txn<'_>,
    id: String,
    from: &str,
    to: &str,
    relation: &str,
    version: i64,
    reason: &str,
    actor: &str,
    at: f64,
) -> Result<(), WriteError> {
    tx.append_entry(&EntryRecord {
        id,
        family: "entry".into(),
        def_name: Some(relation.into()),
        def_version: Some(version),
        body: dict([("reason", Py::str(reason))]),
        attributed_to: actor.into(),
        written_by: Some(UNATTRIBUTED.into()),
        recorded_at: at,
        origin: None,
        link_from: Some(from.into()),
        link_to: Some(to.into()),
        link_relation: Some(relation.into()),
        link_relation_version: Some(version),
    })?;
    Ok(())
}

fn replay(tx: &mut Txn<'_>, asked: &Asked, digest: &str) -> Result<Option<Py>, WriteError> {
    let Some(op) = asked.op.as_deref() else {
        return Ok(None);
    };
    let mut prior = None;
    tx.query(
        PRIOR_KEY,
        &[Param::Text(&asked.author), Param::Text(op)],
        &mut |row| {
            prior = Some((
                text_column(row, 0)?.unwrap_or_default(),
                text_column(row, 1)?
                    .and_then(|raw| pyjson::loads(&raw))
                    .unwrap_or(Py::None),
            ));
            Ok(Flow::Stop)
        },
    )?;
    let Some((first, detail)) = prior else {
        return Ok(None);
    };
    if detail.get("digest").and_then(Py::as_str) != Some(digest) {
        return Err(refused(format!(
            "this operation key was already used for a different request; nothing was written. A new occurrence uses a new key ({first})"
        )));
    }
    let mut result = detail
        .get("result")
        .cloned()
        .unwrap_or(Py::Dict(Vec::new()));
    result.set("replayed", Py::Bool(true));
    Ok(Some(result))
}

fn position(tx: &mut Txn<'_>) -> Result<Position, WriteError> {
    let mut values = [0_u64; 3];
    for (at, sql) in [ENTRY_POSITION, OPERATIONAL_POSITION, DELIVERY_POSITION]
        .into_iter()
        .enumerate()
    {
        tx.query(sql, &[], &mut |row| {
            values[at] = row.value(0)?.integer().unwrap_or(0).max(0) as u64;
            Ok(Flow::Stop)
        })?;
    }
    Ok(Position {
        entry: values[0],
        operational: values[1],
        delivery: values[2],
    })
}

fn home_name(tx: &mut Txn<'_>, conversation: &str) -> Result<String, WriteError> {
    let mut name = String::new();
    tx.query(HOME_NAME, &[Param::Text(conversation)], &mut |row| {
        name = row
            .value(0)?
            .text()
            .and_then(pyjson::loads)
            .and_then(|body| body.get("name").and_then(Py::as_str).map(str::to_owned))
            .unwrap_or_default();
        Ok(Flow::Stop)
    })?;
    Ok(name)
}

fn number(tx: &mut Txn<'_>, conversation: &str, turn: &str) -> Result<i64, WriteError> {
    let mut value = 0;
    tx.query(
        NUMBER,
        &[Param::Text(conversation), Param::Text(turn)],
        &mut |row| {
            value = row.value(0)?.integer().unwrap_or(0);
            Ok(Flow::Stop)
        },
    )?;
    Ok(value)
}

fn operation(tx: &mut Txn<'_>, asked: &Asked, at: f64) -> Result<Py, WriteError> {
    let digest = mentis_record::write::opkeys::digest(&asked.request);
    if let Some(result) = replay(tx, asked, &digest)? {
        return Ok(result);
    }
    if !current_kind(tx, &asked.conversation, "conversation")? {
        return Err(refused(format!(
            "{} is not a conversation in this record",
            asked.conversation
        )));
    }
    if !current_kind(tx, &asked.author, "participant")? {
        return Err(refused("this post's author is not a current Participant"));
    }
    if magnet_owned(tx, &asked.conversation)? {
        return Err(refused(
            "send managed Magnet messages through /fluid/api/requests",
        ));
    }
    if let Some(reply) = asked.replies_to.as_deref()
        && !reply_is_here(tx, reply, &asked.conversation)?
    {
        return Err(refused(
            "the reply target is not a Turn in this Conversation",
        ));
    }
    let mut writable = vec![asked.conversation.as_str()];
    if let Some(reply) = asked.replies_to.as_deref() {
        writable.push(reply);
    }
    tx.ensure_writable(&writable)?;
    let (contribution, contribution_body) = definition(tx, "contribution")?;
    if let Some(Py::List(fields)) = contribution_body.get("fields")
        && !["parts", "addressed_to"]
            .iter()
            .all(|want| fields.iter().any(|field| field.as_str() == Some(want)))
    {
        return Err(refused(
            "the current contribution Kind cannot hold a plain-text Turn",
        ));
    }
    let (in_conversation, _) = definition(tx, "in-conversation")?;
    let replies_to = if asked.replies_to.is_some() {
        Some(definition(tx, "replies-to")?.0)
    } else {
        None
    };
    let turn = door::new_id("ent");
    tx.append_entry(&EntryRecord {
        id: turn.clone(),
        family: "entry".into(),
        def_name: Some("contribution".into()),
        def_version: Some(contribution),
        body: dict([
            (
                "parts",
                Py::List(vec![dict([
                    ("type", Py::str("text")),
                    ("text", Py::str(&asked.text)),
                ])]),
            ),
            ("addressed_to", Py::List(Vec::new())),
        ]),
        attributed_to: asked.author.clone(),
        written_by: Some(UNATTRIBUTED.into()),
        recorded_at: at,
        origin: None,
        link_from: None,
        link_to: None,
        link_relation: None,
        link_relation_version: None,
    })?;
    append_link(
        tx,
        door::new_id("ent"),
        &turn,
        &asked.conversation,
        "in-conversation",
        in_conversation,
        "said here",
        &asked.author,
        at,
    )?;
    if let (Some(reply), Some(version)) = (asked.replies_to.as_deref(), replies_to) {
        append_link(
            tx,
            door::new_id("ent"),
            &turn,
            reply,
            "replies-to",
            version,
            "answers",
            &asked.author,
            at,
        )?;
    }
    tx.append_act(&ActRecord {
        id: door::new_id("opr"),
        at,
        actor: asked.author.clone(),
        act: "turn-said".into(),
        conversation: Some(asked.conversation.clone()),
        turn: Some(turn.clone()),
        detail: Some(dict([("action", Py::str("record-only"))])),
        ..ActRecord::default()
    })?;
    let result = dict([
        ("turn", Py::str(&turn)),
        (
            "number",
            Py::Int(number(tx, &asked.conversation, &turn)?.to_string()),
        ),
        ("action", Py::str("record-only")),
        ("dispatched", Py::Int("0".into())),
        ("expectations", Py::List(Vec::new())),
        ("nothing_is_owed", Py::Bool(true)),
    ]);
    if let Some(op) = asked.op.as_deref() {
        let about = vec![Py::str(&turn)];
        tx.append_act(&ActRecord {
            id: door::new_id("opr"),
            at,
            actor: asked.author.clone(),
            act: KEYED.into(),
            conversation: Some(asked.conversation.clone()),
            about: Some(Py::List(about)),
            detail: Some(dict([
                ("op", Py::str(op)),
                ("digest", Py::str(digest)),
                ("result", result.clone()),
            ])),
            ..ActRecord::default()
        })?;
    }
    Ok(result)
}

fn response(status: u16, value: &Py, client_closes: bool) -> Ended {
    Ended::Answered(answers::send_json(
        status,
        &value.dumps(),
        false,
        client_closes,
    ))
}

pub async fn post(
    client: &mut TcpStream,
    head: &Head,
    target: &str,
    buffer: &mut Vec<u8>,
    still_unread: &mut bool,
    shared: &Shared,
    client_closes: bool,
    core: bool,
) -> Ended {
    if target != PATH
        || head.get("Expect").is_some()
        || head.has_value("Transfer-Encoding")
        || !head.has_value("Content-Length")
        || head.content_length() == 0
        || head.content_length() > BODY_LOOK
        || head
            .get("Content-Type")
            .and_then(|value| value.split(';').next())
            .is_none_or(|value| !value.trim().eq_ignore_ascii_case("application/json"))
    {
        return Ended::NotOwned;
    }
    let length = head.content_length() as usize;
    if !read_body(client, buffer, length).await {
        return Ended::ClientGone;
    }
    let body: Json = match serde_json::from_slice(&buffer[..length]) {
        Ok(value) => value,
        Err(_) => return Ended::NotOwned,
    };
    let agent = if agent_post::addresses_an_agent(&body) {
        // A worker grant on a post names the run that wrote it, which Python observes; without a
        // native dispatcher nothing here could start what the post asks for.
        let owned = shared.native_dispatch()
            && (core || shared.writes(FAMILY))
            && head.get("Authorization").is_none();
        match agent_post::asked(&body) {
            Some(asked) if owned => Some(asked),
            _ => return Ended::NotOwned,
        }
    } else {
        None
    };
    let asked = if agent.is_some() { None } else { asked(&body) };
    if agent.is_none() && asked.is_none() {
        return Ended::NotOwned;
    }
    let Some(writer) = shared.writer() else {
        return Ended::NotOwned;
    };
    if let Some(named) = head.get("X-Mentis-Brain") {
        let here = shared
            .brain_key
            .as_ref()
            .ok()
            .and_then(|value| value.as_deref());
        if here != Some(named.trim()) {
            buffer.drain(..length);
            *still_unread = false;
            return response(
                409,
                &dict([
                    (
                        "error",
                        Py::str(
                            "Nothing was recorded: this page was opened on another Brain than the one this server serves now. Reload the page to see this Brain's own requests; what you typed is still on the page.",
                        ),
                    ),
                    ("kind", Py::str("BrainChanged")),
                ]),
                client_closes,
            );
        }
    }
    if let Some(agent) = agent {
        let ended = ask_an_agent(agent, writer, shared, client_closes).await;
        if !matches!(ended, Ended::NotOwned) {
            buffer.drain(..length);
            *still_unread = false;
        }
        return ended;
    }
    let Some(asked) = asked else {
        return Ended::NotOwned;
    };
    let conversation = asked.conversation.clone();
    let transaction_conversation = conversation.clone();
    let result = writer.run(move |tx| {
        let operation = operation(tx, &asked, now())?;
        Ok((
            operation,
            home_name(tx, &transaction_conversation)?,
            position(tx)?,
        ))
    });
    buffer.drain(..length);
    *still_unread = false;
    match result {
        Ok((operation, name, at)) => {
            let post = operation.get("turn").cloned().unwrap_or(Py::None);
            let answer = dict([
                ("post", post),
                ("home", Py::str(&conversation)),
                ("home_name", Py::str(name)),
                (
                    "number",
                    operation.get("number").cloned().unwrap_or(Py::None),
                ),
                ("action", Py::str("record-only")),
                ("expectations", Py::List(Vec::new())),
                ("dispatched", Py::Int("0".into())),
                (
                    "replayed",
                    Py::Bool(operation.get("replayed").is_some_and(Py::truthy)),
                ),
                ("cursor", change_cursor(at)),
                ("operation", operation),
            ]);
            response(200, &answer, client_closes)
        }
        Err(error) => write_refused(error, client_closes),
    }
}

/// What a write that did not commit answers.
fn write_refused(error: WriteError, client_closes: bool) -> Ended {
    match error {
        WriteError::WriterLockBusy | WriteError::QueueFull => response(
            503,
            &dict([("error", Py::str("the record is busy"))]),
            client_closes,
        ),
        WriteError::NotWritable {
            code,
            conversation,
            error,
            ..
        } => response(
            409,
            &dict([
                ("error", Py::str(error)),
                ("code", Py::str(code)),
                ("conversation", Py::str(conversation)),
                ("kind", Py::str("ConversationNotWritable")),
                ("refused", Py::Bool(true)),
            ]),
            client_closes,
        ),
        error => response(
            422,
            &dict([
                ("error", Py::str(error.to_string())),
                ("refused", Py::Bool(true)),
            ]),
            client_closes,
        ),
    }
}

/// The agent post: one writer job (a second one, given the catalogues, only when a declared
/// default runtime has to be judged), the answer, and then each recorded request's hand-off.
async fn ask_an_agent(
    asked: agent_post::Asked,
    writer: Writer,
    shared: &Shared,
    client_closes: bool,
) -> Ended {
    let conversation = asked.conversation.clone();
    let root = shared.mirror.brain().to_path_buf();
    let mut offers = None;
    loop {
        let judged = offers.is_some();
        let (writer_job, asked_job, root_job, offered) =
            (writer.clone(), asked.clone(), root.clone(), offers.take());
        let ran = tokio::task::spawn_blocking(move || {
            let decided = agent_post::run(
                &writer_job,
                asked_job,
                root_job,
                now(),
                Box::new(door::new_id),
                offered,
            )?;
            let at = writer_job.run(position)?;
            Ok::<_, WriteError>((decided, at))
        })
        .await;
        let (decided, at) = match ran {
            Ok(Ok(ran)) => ran,
            Ok(Err(error)) => return write_refused(error, client_closes),
            Err(error) => {
                return write_refused(refused(format!("the post failed: {error}")), client_closes);
            }
        };
        match decided {
            Decision::NeedsOffers if !judged => offers = Some(shared.mars.offers().await),
            Decision::NeedsOffers | Decision::Forward(_) => return Ended::NotOwned,
            Decision::Refused { status, body } => return response(status, &body, client_closes),
            Decision::Posted(posted) => {
                let answer = agent_post::answer(&conversation, &posted, Some(change_cursor(at)));
                // Started only once all of it is durable. The dispatcher records its own
                // failures, so what is owed is never left without a run or a recorded reason.
                for expectation in posted.dispatch {
                    super::dispatch::hand_off(shared, writer.clone(), expectation);
                }
                return response(200, &answer, client_closes);
            }
        }
    }
}

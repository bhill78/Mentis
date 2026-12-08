//! The post door without Python: every post `crate::agent_post` owns -- one that only records, one
//! that asks an agent for new work or replies to continue it, and one addressed to nobody --
//! recorded in one transaction, its requests handed to native dispatch once durable.
//!
//! These are deliberately exact post shapes. Rich parts, choices and the other work actions remain
//! with the compatibility owner until their complete transactions move. A no-Python build reports
//! those shapes as an unavailable capability; it never sends them to a dead upstream. An agent is
//! asked here only where native dispatch owns the run; with Python attached, anything beyond the
//! plain record-only post only when `MENTIS_RUST_WRITES` names `posting`.

use std::time::{SystemTime, UNIX_EPOCH};

use mentis_ops::window::reads::change_cursor;
use mentis_record::pyjson::{self, Py, dict};
use mentis_record::write::{Txn, WriteError, Writer};
use mentis_record::{Flow, Position};
use serde_json::Value as Json;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;

use super::Shared;
use super::answers::{self, Written};
use super::door::{self, read_body};
use super::grants::BODY_LOOK;
use super::head::Head;
use crate::agent_post::{self, Decision};

pub const PATH: &str = "/fluid/api/posts";

fn conversation_turns_id(path: &str) -> Option<&str> {
    let rest = path.strip_prefix("/api/conversations/")?;
    let (cid, tail) = rest.split_once('/')?;
    if tail == "turns" && !cid.is_empty() && !cid.contains('/') {
        Some(cid)
    } else {
        None
    }
}
/// The `MENTIS_RUST_WRITES` family that opts a front with Python attached into agent posts.
const FAMILY: &str = "posting";
const ENTRY_POSITION: &str = "SELECT COALESCE(MAX(seq), 0) FROM entry";
const OPERATIONAL_POSITION: &str = "SELECT COALESCE(MAX(seq), 0) FROM operational";
const DELIVERY_POSITION: &str = "SELECT COALESCE(MAX(seq), 0) FROM delivery";
/// The body of a record-only post that a front with Python attached records without being opted in.
const PLAIN: [&str; 6] = [
    "conversation",
    "author",
    "text",
    "action",
    "replies_to",
    "op",
];

/// Every read of the door's own, registered with the door's EXPLAIN-plan guard.
pub const STATEMENTS: [&str; 3] = [ENTRY_POSITION, OPERATIONAL_POSITION, DELIVERY_POSITION];

pub enum Ended {
    Answered(Written),
    ClientGone,
    NotOwned,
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

/// Whether the body is the plain record-only post, with its words.
fn plain(body: &Json) -> bool {
    body.as_object().is_some_and(|object| {
        object.keys().all(|key| PLAIN.contains(&key.as_str()))
            && object.get("action").and_then(Json::as_str) == Some(agent_post::RECORD_ONLY)
            && object
                .get("text")
                .and_then(Json::as_str)
                .is_some_and(|text| !text.trim().is_empty())
    })
}

pub(super) fn position(tx: &mut Txn<'_>) -> Result<Position, WriteError> {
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

pub(super) fn response(status: u16, value: &Py, client_closes: bool) -> Ended {
    Ended::Answered(answers::send_json(
        status,
        &value.dumps(),
        false,
        client_closes,
    ))
}

#[allow(clippy::too_many_arguments)]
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
    let path = target.split('?').next().unwrap_or(target);
    if let Some((verb, cid)) = crate::conversation_erasure::parse_path(path) {
        return super::erasure::command(
            client,
            head,
            verb,
            cid,
            buffer,
            still_unread,
            shared,
            client_closes,
            core,
        )
        .await;
    }
    if let Some(cmd) = crate::fluid_commands::parse_path(path) {
        return fluid_command(
            client,
            head,
            cmd,
            buffer,
            still_unread,
            shared,
            client_closes,
            core,
        )
        .await;
    }
    if let Some(api) = api_conversation_command(path) {
        return api_conversation(client, head, api, buffer, still_unread, shared, client_closes, core)
            .await;
    }
    let turns_cid = conversation_turns_id(path);
    if (turns_cid.is_none() && path != PATH)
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
    let mut body: Json = match serde_json::from_slice(&buffer[..length]) {
        Ok(value) => value,
        Err(_) => return Ended::NotOwned,
    };
    if let Some(cid) = turns_cid {
        let Some(obj) = body.as_object_mut() else {
            return Ended::NotOwned;
        };
        obj.insert("conversation".into(), Json::String(cid.to_string()));
    }
    // Without a native dispatcher nothing here could start what a post asks of an agent, or
    // resume the work a choice answers. A run's grant is `X-Mentis-Worker`, which this door has
    // already refused; `Authorization` is the owner's own session, which the gate has admitted.
    let asks =
        agent_post::addresses_an_agent(&body) || body.get("chose").is_some_and(|c| !c.is_null());
    let owned = if asks {
        shared.native_dispatch() && (core || shared.writes(FAMILY))
    } else {
        core || plain(&body) || shared.writes(FAMILY)
    };
    let asked = match agent_post::asked(&body) {
        Some(asked) if owned => asked,
        _ => return Ended::NotOwned,
    };
    let Some(writer) = shared.writer() else {
        return Ended::NotOwned;
    };
    if another_brain(head, shared) {
        buffer.drain(..length);
        *still_unread = false;
        return response(409, &brain_changed(), client_closes);
    }
    let is_production_door = turns_cid.is_some();
    let ended = record(asked, writer, shared, client_closes, is_production_door).await;
    if !matches!(ended, Ended::NotOwned) {
        buffer.drain(..length);
        *still_unread = false;
    }
    ended
}

/// Whether the write names (`X-Mentis-Brain`) another Brain than the one served now.
pub(super) fn another_brain(head: &Head, shared: &Shared) -> bool {
    head.get("X-Mentis-Brain").is_some_and(|named| {
        let here = shared
            .brain_key
            .as_ref()
            .ok()
            .and_then(|value| value.as_deref());
        here != Some(named.trim())
    })
}

/// `web.BRAIN_CHANGED`'s answer.
pub(super) fn brain_changed() -> Py {
    dict([
        (
            "error",
            Py::str(
                "Nothing was recorded: this page was opened on another Brain than the one this server serves now. Reload the page to see this Brain's own requests; what you typed is still on the page.",
            ),
        ),
        ("kind", Py::str("BrainChanged")),
    ])
}

/// What a write that did not commit answers.
pub(super) fn write_refused(error: WriteError, client_closes: bool) -> Ended {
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

/// One post: one writer job (a second one, given the catalogues, only when a declared default
/// runtime has to be judged), the answer, and then each recorded request's hand-off.
async fn record(
    mut asked: agent_post::Asked,
    writer: Writer,
    shared: &Shared,
    client_closes: bool,
    is_production_door: bool,
) -> Ended {
    let conversation = asked.conversation.clone();
    let root = shared.mirror.brain().to_path_buf();
    // What the render engine says of the objects the post references is read before the writer job,
    // never inside it: a post whose objects can't be read is Python's.
    if let Some(wanted) = asked.object_addresses() {
        let context = shared.context.clone();
        let read = tokio::task::spawn_blocking(move || {
            let mut readings = crate::objectref::Readings::new();
            for address in wanted {
                let reached = mentis_ops::object_reads::read_exact(
                    &context.window,
                    &*context.record,
                    mentis_record::ReadClass::Foreground,
                    &address,
                )?;
                readings.insert(address, reached);
            }
            Ok::<_, mentis_ops::OpError>(readings)
        })
        .await;
        match read {
            Ok(Ok(readings)) => asked.exact = Some(readings),
            _ => return Ended::NotOwned,
        }
    }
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
            // The production Turns door sends no managed request (`/fluid/api/posts` does, in
            // Python: `commands.post_command`), so it answers as Python's own Turns door does.
            Decision::Forward(why) if is_production_door && why == agent_post::MANAGED_REQUEST => {
                return response(422, &agent_post::managed_door_refusal_body(), client_closes);
            }
            Decision::NeedsOffers | Decision::Forward(_) => return Ended::NotOwned,
            Decision::Refused { status, body } => return response(status, &body, client_closes),
            Decision::Posted(posted) => {
                let answer = if is_production_door {
                    posted.operation
                } else {
                    agent_post::answer(&conversation, &posted, Some(change_cursor(at)))
                };
                // Started only once all of it is durable. The dispatcher records its own
                // failures, so what is owed is never left without a run or a recorded reason.
                for (expectation, said) in posted.dispatch {
                    super::dispatch::hand_off(shared, writer.clone(), expectation, said);
                }
                for (work, act) in posted.resumed {
                    super::dispatch::hand_off_asked(
                        shared,
                        writer.clone(),
                        crate::turns::Dispatch {
                            expectation: work,
                            resumed_from: Some(act),
                            child_of: None,
                            said: Default::default(),
                        },
                    );
                }
                return response(200, &answer, client_closes);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn fluid_command(
    client: &mut TcpStream,
    head: &Head,
    cmd: crate::fluid_commands::Command,
    buffer: &mut Vec<u8>,
    still_unread: &mut bool,
    shared: &Shared,
    client_closes: bool,
    core: bool,
) -> Ended {
    let length = match read_json_object_body(
        client,
        head,
        buffer,
        still_unread,
        shared,
        client_closes,
        core,
        FAMILY,
        NotAnObject::Refused,
    )
    .await
    {
        BodyRead::Ready { length, .. } => length,
        BodyRead::Done(ended) => return ended,
    };
    let body = match serde_body(&buffer[..length]) {
        Some(body) => body,
        None => return Ended::NotOwned,
    };
    // A run's grant is `X-Mentis-Worker`, which the door has already refused (`_door_refused`);
    // `Authorization` is the owner's own session, which the gate has admitted.
    let asks = crate::fluid_commands::addresses_an_agent(&cmd, &body);
    if asks && !shared.native_dispatch() {
        return Ended::NotOwned;
    }
    let Some(writer) = shared.writer() else {
        return Ended::NotOwned;
    };
    let mut cmd = cmd;
    if let crate::fluid_commands::Command::ConversationState(
        cid,
        crate::conversation_commands::Change::Trash,
        here,
    ) = &mut cmd
    {
        match here_of(shared, cid).await {
            Ok(seen) => *here = seen,
            Err(why) => {
                buffer.drain(..length);
                *still_unread = false;
                return write_refused(why, client_closes);
            }
        }
    }
    let brain = head.get("X-Mentis-Brain").map(|value| value.trim().to_owned());
    let ended = record_fluid_command(cmd, body, writer, shared, client_closes, brain).await;
    if !matches!(ended, Ended::NotOwned) {
        buffer.drain(..length);
        *still_unread = false;
    }
    ended
}

async fn record_fluid_command(
    cmd: crate::fluid_commands::Command,
    body: Json,
    writer: Writer,
    shared: &Shared,
    client_closes: bool,
    brain: Option<String>,
) -> Ended {
    use crate::fluid_commands::Decision as CmdDecision;
    let root = shared.mirror.brain().to_path_buf();
    let (render_window, render_bundle) = if crate::fluid_commands::needs_render_bundle(&cmd) {
        match shared.context.window.bundle() {
            Ok(bundle) => (
                Some(shared.context.window.clone()),
                Some(std::sync::Arc::new(bundle)),
            ),
            Err(_) => return Ended::NotOwned,
        }
    } else {
        (None, None)
    };
    let mut offers = None;
    loop {
        let judged = offers.is_some();
        let (writer_job, cmd_job, body_job, root_job, offered, brain_job) = (
            writer.clone(),
            cmd.clone(),
            body.clone(),
            root.clone(),
            offers.take(),
            brain.clone(),
        );
        let window_job = render_window.clone();
        let bundle_job = render_bundle.clone();
        let ran = tokio::task::spawn_blocking(move || {
            let decided = crate::fluid_commands::run(
                &writer_job,
                cmd_job,
                body_job,
                root_job,
                now(),
                Box::new(door::new_id),
                offered,
                window_job,
                bundle_job,
                brain_job,
            )?;
            let at = writer_job.run(position)?;
            Ok::<_, WriteError>((decided, at))
        })
        .await;
        let (decided, at) = match ran {
            Ok(Ok(ran)) => ran,
            // Python's Fluid POST handler answers a Conversation that takes no writes with the
            // refusal and `refused`, without the `kind` the `/api` doors add.
            Ok(Err(WriteError::NotWritable {
                code,
                conversation,
                error,
                ..
            })) => {
                return response(
                    409,
                    &dict([
                        ("error", Py::str(error)),
                        ("code", Py::str(code)),
                        ("conversation", Py::str(conversation)),
                        ("refused", Py::Bool(true)),
                    ]),
                    client_closes,
                );
            }
            Ok(Err(error)) => return write_refused(error, client_closes),
            Err(error) => {
                return write_refused(
                    refused(format!("the command failed: {error}")),
                    client_closes,
                );
            }
        };
        match decided {
            CmdDecision::NeedsOffers if !judged => offers = Some(shared.mars.offers().await),
            CmdDecision::NeedsOffers | CmdDecision::Forward(_) => return Ended::NotOwned,
            CmdDecision::Refused { status, body } | CmdDecision::Audited { status, body } => {
                return response(status, &body, client_closes);
            }
            CmdDecision::Done(mut done) => {
                done.body.set("cursor", change_cursor(at));
                for expectation in &done.reconcile {
                    let writer = writer.clone();
                    let expectation = expectation.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        crate::mars::completion::reconcile_held_by(&writer, &expectation)
                    })
                    .await;
                }
                // A Conversation command answers with the Conversation as Fluid's entity read
                // projects it after the commit (`_project_conversation`).
                if let Some(named) = cmd.projected() {
                    let cid = named
                        .map(str::to_owned)
                        .or_else(|| done.body.get("conversation").and_then(Py::as_str).map(str::to_owned));
                    let context = shared.context.clone();
                    let projection = match cid {
                        Some(cid) => tokio::task::spawn_blocking(move || {
                            crate::handlers::conversation_projection(&context, &cid)
                        })
                        .await
                        .ok()
                        .flatten(),
                        None => None,
                    };
                    done.body.set("projection", projection.unwrap_or(Py::None));
                }
                // `members` also answers with the posts it changed as they now read.
                if cmd.posts_projected() {
                    let mut changed: Vec<String> = Vec::new();
                    for side in ["added", "ended"] {
                        if let Some(Py::List(items)) = done.body.get(side) {
                            for post in items.iter().filter_map(|x| x.get("post")) {
                                if let Some(post) = post.as_str().filter(|p| !p.is_empty())
                                    && !changed.iter().any(|c| c == post)
                                {
                                    changed.push(post.to_owned());
                                }
                            }
                        }
                    }
                    let posts = if changed.is_empty() {
                        Some(Py::List(Vec::new()))
                    } else {
                        let context = shared.context.clone();
                        tokio::task::spawn_blocking(move || {
                            crate::handlers::posts_projection(&context, changed)
                        })
                        .await
                        .ok()
                        .flatten()
                    };
                    done.body.set("posts", posts.unwrap_or(Py::None));
                }
                for (expectation, said) in done.dispatch {
                    super::dispatch::hand_off(shared, writer.clone(), expectation, said);
                }
                return response(done.status, &done.body, client_closes);
            }
        }
    }
}

/// Production's Conversation commands this door owns (`crate::conversation_commands`).
#[derive(Clone, Debug)]
enum ApiCommand {
    /// `POST /api/conversations`.
    Open,
    /// `POST /api/conversations/<id>/topics`.
    Topic(String),
}

fn api_conversation_command(path: &str) -> Option<ApiCommand> {
    if path == "/api/conversations" {
        return Some(ApiCommand::Open);
    }
    let (cid, tail) = path.strip_prefix("/api/conversations/")?.split_once('/')?;
    (tail == "topics" && !cid.is_empty()).then(|| ApiCommand::Topic(cid.to_owned()))
}

/// The `MENTIS_RUST_WRITES` family that opts a front with Python attached into production's
/// Conversation commands.
const CONVERSATIONS_FAMILY: &str = "conversations";

/// `POST /api/conversations` and `POST /api/conversations/<id>/topics`: the same door checks as
/// the post door, one writer job, production's answers (200 throughout, 400 for what raised, 409
/// for a Conversation that can't be written).
#[allow(clippy::too_many_arguments)]
async fn api_conversation(
    client: &mut TcpStream,
    head: &Head,
    api: ApiCommand,
    buffer: &mut Vec<u8>,
    still_unread: &mut bool,
    shared: &Shared,
    client_closes: bool,
    core: bool,
) -> Ended {
    let length = match read_json_object_body(
        client,
        head,
        buffer,
        still_unread,
        shared,
        client_closes,
        core,
        CONVERSATIONS_FAMILY,
        // Production answers a non-object by what its route then raises, which this door doesn't
        // reproduce.
        NotAnObject::NotOwned,
    )
    .await
    {
        BodyRead::Ready { length, .. } => length,
        BodyRead::Done(ended) => return ended,
    };
    let body = match serde_body(&buffer[..length]) {
        Some(body) => body,
        None => return Ended::NotOwned,
    };
    let Some(writer) = shared.writer() else {
        return Ended::NotOwned;
    };
    let root = shared.mirror.brain().to_path_buf();
    let ran = tokio::task::spawn_blocking(move || {
        crate::conversation_commands::run_api(
            &writer,
            match api {
                ApiCommand::Open => None,
                ApiCommand::Topic(cid) => Some(cid),
            },
            body,
            root,
            now(),
            Box::new(door::new_id),
        )
    })
    .await;
    use crate::fluid_commands::Decision as CmdDecision;
    let ended = match ran {
        Ok(Ok(CmdDecision::Done(done))) => response(done.status, &done.body, client_closes),
        Ok(Ok(CmdDecision::Refused { status, body } | CmdDecision::Audited { status, body })) => {
            response(status, &body, client_closes)
        }
        Ok(Ok(CmdDecision::NeedsOffers | CmdDecision::Forward(_))) | Err(_) => {
            return Ended::NotOwned;
        }
        Ok(Err(error)) => write_refused(error, client_closes),
    };
    buffer.drain(..length);
    *still_unread = false;
    ended
}

/// What only this door observes of the work in one Conversation (`fluid.commands.in_flight`,
/// `dispatching_now`): the runs MARS holds there, as the Conversation's row counts them, and the
/// requests being handed to dispatch now. Trash and the permanent deletion both add it to the
/// record's own work check. Where the runs can't be read it refuses, as Python raises: an unread
/// run is not no run.
pub(super) async fn here_of(
    shared: &Shared,
    cid: &str,
) -> Result<crate::conversation_commands::Here, WriteError> {
    let context = shared.context.clone();
    let asked = cid.to_owned();
    let unread = |detail: String| WriteError::Refused {
        detail: format!("the runs in this conversation could not be read: {detail}"),
    };
    let row = tokio::task::spawn_blocking(move || crate::handlers::conversation_row(&context, &asked))
        .await
        .map_err(|e| unread(e.to_string()))?
        .map_err(unread)?;
    let running = row
        .as_ref()
        .and_then(|row| row.get("working"))
        .and_then(|working| match working {
            Py::Int(n) => n.parse::<u64>().ok(),
            _ => None,
        })
        .unwrap_or(0);
    Ok(crate::conversation_commands::Here {
        running,
        dispatching: super::dispatch::dispatching_now().into_iter().collect(),
    })
}

/// Python's 415: a JSON body is JSON by its declared type. `None` where the request may go on.
pub(super) fn unsupported_type(head: &Head, length: usize) -> Option<Py> {
    let bad = length > 0
        && head
            .get("Content-Type")
            .and_then(|value| value.split(';').next())
            .is_none_or(|value| !value.trim().eq_ignore_ascii_case("application/json"));
    bad.then(|| {
        dict([
            (
                "error",
                Py::str("a JSON route takes Content-Type: application/json"),
            ),
            ("kind", Py::str("PermissionError")),
        ])
    })
}

/// Shared framing, wrong-Brain, 415 Content-Type and JSON object body reading for native owner
/// write doors (`POST /api/anchors`, `POST /fluid/api/work/<id>/workflow`, the Fluid commands and
/// production's Conversation commands).
pub(super) enum BodyRead {
    Ready { body: Py, length: usize },
    Done(Ended),
}

/// What a door answers, with no Python attached, to a body that is not a JSON object.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum NotAnObject {
    /// Fluid's own 400.
    Refused,
    /// Nothing: the door doesn't own it.
    NotOwned,
}

/// The body the shared reader accepted, as the command writers take it; `None` where this JSON
/// reader can't hold what Python's can.
pub(super) fn serde_body(read: &[u8]) -> Option<Json> {
    if read.is_empty() {
        return Some(Json::Object(serde_json::Map::new()));
    }
    serde_json::from_slice(read).ok().filter(Json::is_object)
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn read_json_object_body(
    client: &mut TcpStream,
    head: &Head,
    buffer: &mut Vec<u8>,
    still_unread: &mut bool,
    shared: &Shared,
    client_closes: bool,
    core: bool,
    family: &str,
    not_an_object: NotAnObject,
) -> BodyRead {
    if !(core || shared.writes(family))
        || (!core && head.get("Expect").is_some())
        || head.has_value("Transfer-Encoding")
        || !head.has_value("Content-Length")
        || head.content_length() > BODY_LOOK
    {
        return BodyRead::Done(Ended::NotOwned);
    }
    if core && head.expects_continue() {
        let _ = client.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").await;
    }
    let length = head.content_length() as usize;
    if !read_body(client, buffer, length).await {
        return BodyRead::Done(Ended::ClientGone);
    }
    if another_brain(head, shared) {
        buffer.drain(..length);
        *still_unread = false;
        return BodyRead::Done(response(409, &brain_changed(), client_closes));
    }
    if let Some(refusal) = unsupported_type(head, length) {
        buffer.drain(..length);
        *still_unread = false;
        return BodyRead::Done(response(415, &refusal, client_closes));
    }
    let body = if length == 0 {
        Py::Dict(Vec::new())
    } else {
        match std::str::from_utf8(&buffer[..length])
            .ok()
            .and_then(pyjson::loads)
        {
            Some(value) if value.is_dict() => value,
            Some(_) => {
                if !core || not_an_object == NotAnObject::NotOwned {
                    return BodyRead::Done(Ended::NotOwned);
                }
                buffer.drain(..length);
                *still_unread = false;
                return BodyRead::Done(response(
                    400,
                    &dict([
                        ("error", Py::str("the body is a JSON object")),
                        ("kind", Py::str("BadRequest")),
                    ]),
                    client_closes,
                ));
            }
            None => {
                if !core || not_an_object == NotAnObject::NotOwned {
                    return BodyRead::Done(Ended::NotOwned);
                }
                buffer.drain(..length);
                *still_unread = false;
                return BodyRead::Done(response(
                    400,
                    &dict([
                        ("error", Py::str("the body is not JSON")),
                        ("kind", Py::str("BadRequest")),
                    ]),
                    client_closes,
                ));
            }
        }
    };
    BodyRead::Ready { body, length }
}

/// `POST /api/anchors`: find or create an anchor on a Turn version or text range
/// (`crate::anchors::run_create_anchor`), matching Python's `/api/anchors` door and answers.
#[allow(
    clippy::too_many_arguments,
    reason = "the connection's own state, as the post door takes it"
)]
pub async fn create_anchor(
    client: &mut TcpStream,
    head: &Head,
    buffer: &mut Vec<u8>,
    still_unread: &mut bool,
    shared: &Shared,
    client_closes: bool,
    core: bool,
) -> Ended {
    let (body, length) = match read_json_object_body(
        client,
        head,
        buffer,
        still_unread,
        shared,
        client_closes,
        core,
        FAMILY,
        NotAnObject::Refused,
    )
    .await
    {
        BodyRead::Ready { body, length } => (body, length),
        BodyRead::Done(ended) => return ended,
    };
    let Some(writer) = shared.writer() else {
        return Ended::NotOwned;
    };
    let root = shared.mirror.brain().to_path_buf();
    let ran = tokio::task::spawn_blocking(move || {
        crate::anchors::run_create_anchor(&writer, body, root, now(), Box::new(door::new_id))
    })
    .await;
    let ended = match ran {
        Ok(Ok(crate::anchors::ApiDecision::Answered { status, body })) => {
            response(status, &body, client_closes)
        }
        Ok(Ok(crate::anchors::ApiDecision::Forward(_))) => return Ended::NotOwned,
        Ok(Err(error)) => write_refused(error, client_closes),
        Err(error) => write_refused(
            refused(format!("the anchor write failed: {error}")),
            client_closes,
        ),
    };
    buffer.drain(..length);
    *still_unread = false;
    ended
}

/// Extract `<id>` from `/fluid/api/work/<id>/workflow`.
fn work_workflow_id(path: &str) -> Option<&str> {
    let rest = path.strip_prefix("/fluid/api/work/")?;
    let (eid, tail) = rest.split_once('/')?;
    if tail == "workflow" && !eid.is_empty() && !eid.contains('/') {
        Some(eid)
    } else {
        None
    }
}

/// `POST /fluid/api/work/<id>/workflow`: the owner changes the Workflow governing an active
/// request (`crate::change_workflow::run_owner_change_workflow`).
#[allow(
    clippy::too_many_arguments,
    reason = "the connection's own state, as the post door takes it"
)]
pub async fn work_workflow(
    client: &mut TcpStream,
    head: &Head,
    target: &str,
    buffer: &mut Vec<u8>,
    still_unread: &mut bool,
    shared: &Shared,
    client_closes: bool,
    core: bool,
) -> Ended {
    let path = target.split('?').next().unwrap_or(target);
    let Some(eid) = work_workflow_id(path).map(str::to_owned) else {
        return Ended::NotOwned;
    };
    let (body, length) = match read_json_object_body(
        client,
        head,
        buffer,
        still_unread,
        shared,
        client_closes,
        core,
        "workflow_writes",
        NotAnObject::Refused,
    )
    .await
    {
        BodyRead::Ready { body, length } => (body, length),
        BodyRead::Done(ended) => return ended,
    };
    let Some(writer) = shared.writer() else {
        return Ended::NotOwned;
    };
    let root = shared.mirror.brain().to_path_buf();
    let ran = tokio::task::spawn_blocking(move || {
        let decided = crate::change_workflow::run_owner_change_workflow(
            &writer,
            &eid,
            body,
            root,
            now(),
            Box::new(door::new_id),
        )?;
        let at = writer.run(position)?;
        Ok::<_, WriteError>((decided, at))
    })
    .await;
    let ended = match ran {
        Ok(Ok((crate::change_workflow::OwnerDecision::Done(mut out), at))) => {
            out.set("cursor", change_cursor(at));
            response(200, &out, client_closes)
        }
        Ok(Ok((crate::change_workflow::OwnerDecision::Refused { status, body }, _))) => {
            response(status, &body, client_closes)
        }
        Ok(Ok((crate::change_workflow::OwnerDecision::Forward(_), _))) => return Ended::NotOwned,
        Ok(Err(WriteError::NotWritable {
            code,
            conversation,
            error,
            ..
        })) => response(
            409,
            &dict([
                ("error", Py::str(error)),
                ("code", Py::str(code)),
                ("conversation", Py::str(conversation)),
                ("refused", Py::Bool(true)),
            ]),
            client_closes,
        ),
        Ok(Err(error)) => write_refused(error, client_closes),
        Err(error) => write_refused(
            refused(format!("the workflow change failed: {error}")),
            client_closes,
        ),
    };
    buffer.drain(..length);
    *still_unread = false;
    ended
}

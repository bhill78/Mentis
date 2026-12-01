//! `POST /api/conversations/<id>/participants` at the front: the owner brings a Participant into a
//! Conversation, recorded by [`crate::add_participant`] in one writer job. The same door checks as
//! the post door. The no-Python route table owns it outright; with Python attached only where
//! `MENTIS_RUST_WRITES` names `participants`.

use std::time::{SystemTime, UNIX_EPOCH};

use mentis_record::pyjson;
use tokio::net::TcpStream;

use super::Shared;
use super::door::{self, read_body};
use super::grants::BODY_LOOK;
use super::head::Head;
use super::post::{Ended, another_brain, brain_changed, response, write_refused};
use crate::add_participant::{self, Decision};

/// The `MENTIS_RUST_WRITES` family that opts a front with Python attached into this door.
const FAMILY: &str = "participants";

/// The Conversation of `/api/conversations/<id>/participants`.
pub(super) fn conversation(path: &str) -> Option<&str> {
    let (cid, tail) = path.strip_prefix("/api/conversations/")?.split_once('/')?;
    (tail == "participants" && !cid.is_empty()).then_some(cid)
}

/// `core`: no Python answers what this doesn't own.
#[allow(
    clippy::too_many_arguments,
    reason = "the connection's own state, as the post door takes it"
)]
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
    let Some(conversation) = conversation(path) else {
        return Ended::NotOwned;
    };
    if !(core || shared.writes(FAMILY))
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
    let Some(asked) = std::str::from_utf8(&buffer[..length])
        .ok()
        .and_then(pyjson::loads)
        .and_then(|body| add_participant::asked(conversation, &body))
    else {
        return Ended::NotOwned;
    };
    let Some(writer) = shared.writer() else {
        return Ended::NotOwned;
    };
    let ended = if another_brain(head, shared) {
        response(409, &brain_changed(), client_closes)
    } else {
        let root = shared.mirror.brain().to_path_buf();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0.0, |elapsed| elapsed.as_secs_f64());
        let ran = tokio::task::spawn_blocking(move || {
            add_participant::run(&writer, asked, root, now, Box::new(door::new_id))
        })
        .await;
        match ran {
            Ok(Ok(Decision::Answered(answer))) => response(200, &answer, client_closes),
            Ok(Ok(Decision::NotWritable(refused))) => response(409, &refused, client_closes),
            Ok(Ok(Decision::Forward(_))) => return Ended::NotOwned,
            Ok(Err(error)) => write_refused(error, client_closes),
            Err(_) => return Ended::NotOwned,
        }
    };
    buffer.drain(..length);
    *still_unread = false;
    ended
}

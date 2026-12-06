//! Front HTTP door for Personas, Conversation instructions, and Participant management
//! (`crate::persona_writes`):
//! - `POST /api/personas` (`governance` write family)
//! - `POST /api/conversations/<id>/instructions` (`governance` write family)
//! - `POST /api/participants/<id>/{rename,runtime-default,designated-persona}` (`participants`
//!   write family)
//!
//! The caller has already passed `refused_origin`, `Door::Api` (Host, `X-Mentis-Client`, no worker
//! grant), and `shared.owner_write.admits_write` in `front::connection`. The no-Python route table
//! owns these routes outright (`core = true`); with Python attached they run natively only when
//! `MENTIS_RUST_WRITES` names their family.

use std::collections::BTreeSet;
use std::time::{SystemTime, UNIX_EPOCH};

use mentis_record::pyjson::{self, Py, dict};
use tokio::net::TcpStream;

use super::Shared;
use super::door::{self, read_body};
use super::grants::BODY_LOOK;
use super::head::Head;
use super::post::{Ended, another_brain, brain_changed, response, write_refused};
use crate::persona_writes::{self, Decision};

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
    family: &str,
) -> Ended {
    let path = target.split(['?', '#']).next().unwrap_or(target);
    if !(core || shared.writes(family))
        || head.get("Expect").is_some()
        || head.has_value("Transfer-Encoding")
        || !head.has_value("Content-Length")
        || head.content_length() > BODY_LOOK
    {
        return Ended::NotOwned;
    }
    let bad_ctype = head.content_length() > 0
        && head
            .get("Content-Type")
            .and_then(|value| value.split(';').next())
            .is_none_or(|value| !value.trim().eq_ignore_ascii_case("application/json"));
    if bad_ctype && !core {
        return Ended::NotOwned;
    }
    let length = head.content_length() as usize;
    if !read_body(client, buffer, length).await {
        return Ended::ClientGone;
    }
    if bad_ctype {
        buffer.drain(..length);
        *still_unread = false;
        return response(
            415,
            &dict([
                (
                    "error",
                    Py::str("a JSON route takes Content-Type: application/json"),
                ),
                ("kind", Py::str("PermissionError")),
            ]),
            client_closes,
        );
    }
    let body = if length == 0 {
        Some(Py::Dict(Vec::new()))
    } else {
        std::str::from_utf8(&buffer[..length])
            .ok()
            .and_then(pyjson::loads)
    };
    let Some(body) = body else {
        return Ended::NotOwned;
    };
    let Some(asked) = persona_writes::asked(path, &body) else {
        return Ended::NotOwned;
    };
    let Some(writer) = shared.writer() else {
        return Ended::NotOwned;
    };
    let ended = if another_brain(head, shared) {
        response(409, &brain_changed(), client_closes)
    } else {
        let known_runtimes = if asked.needs_known_runtimes() && shared.mars.configured() {
            let offers = shared.mars.offers().await;
            let mut names = BTreeSet::new();
            for backend in crate::mars::selection::catalogued(&offers) {
                if let Some(id) = backend.get("id").and_then(serde_json::Value::as_str)
                    && !id.is_empty()
                {
                    names.insert(id.to_owned());
                }
            }
            names.into_iter().collect()
        } else {
            Vec::new()
        };
        let root = shared.mirror.brain().to_path_buf();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0.0, |elapsed| elapsed.as_secs_f64());
        let ran = tokio::task::spawn_blocking(move || {
            persona_writes::run(
                &writer,
                asked,
                known_runtimes,
                root,
                now,
                Box::new(door::new_id),
            )
        })
        .await;
        match ran {
            Ok(Ok(Decision::Answered(answer))) => response(200, &answer, client_closes),
            Ok(Ok(Decision::Forward(_))) => return Ended::NotOwned,
            Ok(Err(error)) => write_refused(error, client_closes),
            Err(_) => return Ended::NotOwned,
        }
    };
    buffer.drain(..length);
    *still_unread = false;
    ended
}

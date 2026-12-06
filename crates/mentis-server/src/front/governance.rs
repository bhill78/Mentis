//! `POST /api/suitability[/<id>/establish|decline|supersede]` and `/api/governance/arrive` at
//! the front: the owner's governance writes, recorded by [`crate::governance_writes`] in one writer
//! job. The caller has passed the owner's door. The no-Python route table owns them outright; with
//! Python attached only where `MENTIS_RUST_WRITES` names `governance`.

use std::time::{SystemTime, UNIX_EPOCH};

use mentis_record::pyjson::{self, Py};
use tokio::net::TcpStream;

use super::Shared;
use super::door::{self, read_body};
use super::grants::BODY_LOOK;
use super::head::Head;
use super::post::{Ended, another_brain, brain_changed, response, unsupported_type, write_refused};
use crate::entry_governance_writes;
use crate::entry_writes;
use crate::governance_writes::{self, Decision};
use crate::summary_writes;

/// The `MENTIS_RUST_WRITES` family that opts a front with Python attached into this door.
const FAMILY: &str = "governance";
const ENTRY_FAMILY: &str = entry_writes::FAMILY;

/// Which of the owner's writes the request is.
enum Write {
    Entry(entry_writes::Asked),
    Governance(governance_writes::Asked),
    EntryGovernance(entry_governance_writes::Asked),
    Summary(summary_writes::Asked),
}

/// Owner decisions which the compatibility route can attempt natively without opting every
/// governance write into Rust. Unsupported shapes still return `NotOwned` to the attached Python.
fn native_entry_decision(path: &str) -> bool {
    let Some(rest) = path.strip_prefix("/api/entries/") else {
        return false;
    };
    let Some((entry, act)) = rest.split_once('/') else {
        return false;
    };
    !entry.is_empty() && matches!(act, "adopt" | "decline")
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
    // Python reads the path without its query.
    let path = target.split(['?', '#']).next().unwrap_or(target);
    if !(core
        || shared.writes(FAMILY)
        || shared.writes(ENTRY_FAMILY)
        || native_entry_decision(path))
        || head.get("Expect").is_some()
        || head.has_value("Transfer-Encoding")
        || !head.has_value("Content-Length")
        || head.content_length() > BODY_LOOK
    {
        return Ended::NotOwned;
    }
    let length = head.content_length() as usize;
    if !read_body(client, buffer, length).await {
        return Ended::ClientGone;
    }
    // A body is JSON by its declared type; no body is `{}`.
    if let Some(refusal) = unsupported_type(head, length) {
        buffer.drain(..length);
        *still_unread = false;
        return response(415, &refusal, client_closes);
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
    let asked = match entry_writes::asked(path, &body) {
        Some(entry) => Write::Entry(entry),
        None => match entry_governance_writes::asked(path, &body) {
            Some(entry) => Write::EntryGovernance(entry),
            None => match summary_writes::asked(path, &body) {
                Some(summary) => Write::Summary(summary),
                None => match governance_writes::asked(path, &body) {
                    Some(decision) => Write::Governance(decision),
                    None => return Ended::NotOwned,
                },
            },
        },
    };
    let Some(writer) = shared.writer() else {
        return Ended::NotOwned;
    };
    let ended = if another_brain(head, shared) {
        response(409, &brain_changed(), client_closes)
    } else {
        let root = shared.mirror.brain().to_path_buf();
        let window = shared.context.window.clone();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0.0, |elapsed| elapsed.as_secs_f64());
        let ran = tokio::task::spawn_blocking(move || match asked {
            Write::Entry(asked) => {
                entry_writes::run(&writer, asked, root, window, now, Box::new(door::new_id))
                    .map(|decision| (decision, true))
            }
            Write::Governance(asked) => {
                governance_writes::run(&writer, asked, root, now, Box::new(door::new_id))
                    .map(|decision| (decision, false))
            }
            Write::EntryGovernance(asked) => {
                entry_governance_writes::run(&writer, asked, root, now, Box::new(door::new_id))
                    .map(|decision| (decision, true))
            }
            Write::Summary(asked) => {
                summary_writes::run(&writer, asked, root, now).map(|ended| match ended {
                    summary_writes::Decision::Answered(answer) => {
                        (Decision::Answered(answer), false)
                    }
                    summary_writes::Decision::Forward(why) => (Decision::Forward(why), false),
                })
            }
        })
        .await;
        match ran {
            Ok(Ok((Decision::Answered(answer), _))) => response(200, &answer, client_closes),
            // Python's generic entry route returns diagnostics normally (HTTP 200).
            Ok(Ok((Decision::Refused(refused), entry))) => {
                response(if entry { 200 } else { 400 }, &refused, client_closes)
            }
            Ok(Ok((Decision::Forward(_), _))) => return Ended::NotOwned,
            Ok(Err(error)) => write_refused(error, client_closes),
            Err(_) => return Ended::NotOwned,
        }
    };
    buffer.drain(..length);
    *still_unread = false;
    ended
}

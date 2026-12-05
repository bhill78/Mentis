//! `POST /fluid/api/needs-you/progress`: the owner keeps their progress through Needs You
//! (`crate::needs_progress`). The door has already admitted the owner's write; this reads the
//! JSON body, refuses another Brain's page, and merges the change beside the Brain. Never Python's.

use std::time::{SystemTime, UNIX_EPOCH};

use mentis_record::pyjson::{self, Py, dict};
use tokio::net::TcpStream;

use super::Shared;
use super::door::read_body;
use super::head::Head;
use super::post::{Ended, another_brain, brain_changed, response};

pub async fn post(
    client: &mut TcpStream,
    head: &Head,
    target: &str,
    buffer: &mut Vec<u8>,
    still_unread: &mut bool,
    shared: &Shared,
    client_closes: bool,
) -> Ended {
    let path = target.split('?').next().unwrap_or(target);
    if path != "/fluid/api/needs-you/progress"
        || head.get("Expect").is_some()
        || head.has_value("Transfer-Encoding")
        || !head.has_value("Content-Length")
    {
        return Ended::NotOwned;
    }
    let length = head.content_length() as usize;
    let refuse = |status: u16, why: &str| {
        response(status, &dict([("error", Py::str(why)), ("kind", Py::str("ValueError"))]), client_closes)
    };
    if length > crate::needs_progress::BODY_MAX {
        return refuse(413, "a change to Needs You progress is at most 256 KiB");
    }
    if !read_body(client, buffer, length).await {
        return Ended::ClientGone;
    }
    let raw: Vec<u8> = buffer.drain(..length).collect();
    *still_unread = false;
    if another_brain(head, shared) {
        return response(409, &brain_changed(), client_closes);
    }
    let is_json = head
        .get("Content-Type")
        .and_then(|value| value.split(';').next())
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("application/json"));
    if !is_json {
        return refuse(415, "a JSON route takes Content-Type: application/json");
    }
    let Ok(change) = serde_json::from_slice::<serde_json::Value>(&raw) else {
        return refuse(400, "the body is not JSON");
    };
    let root = shared.mirror.brain().to_path_buf();
    let at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |v| v.as_secs_f64());
    let ran =
        tokio::task::spawn_blocking(move || crate::needs_progress::write(&root, &change, at)).await;
    match ran {
        Ok(Ok(kept)) => match pyjson::loads(&kept.to_string()) {
            Some(body) => response(200, &body, client_closes),
            None => refuse(500, "what is kept could not be said"),
        },
        Ok(Err(crate::needs_progress::Refused(why))) => refuse(400, &why),
        Err(e) => refuse(500, &format!("the change failed: {e}")),
    }
}

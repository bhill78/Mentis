//! Streaming owner API writes that are neither posts nor governance.

use std::time::{SystemTime, UNIX_EPOCH};

use mentis_record::write::WriteError;
use serde_json::Value as Json;
use tokio::net::TcpStream;

use super::Shared;
use super::door::{self, read_body};
use super::grants::BODY_LOOK;
use super::head::Head;
use super::post::{Ended, another_brain, brain_changed, response, write_refused};

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |v| v.as_secs_f64())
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
) -> Ended {
    let path = target.split('?').next().unwrap_or(target);
    if path != "/api/operations/void"
        || head.get("Expect").is_some()
        || head.has_value("Transfer-Encoding")
        || !head.has_value("Content-Length")
        || head.content_length() == 0
        || head.content_length() > BODY_LOOK
        || head
            .get("Content-Type")
            .and_then(|v| v.split(';').next())
            .is_none_or(|v| !v.trim().eq_ignore_ascii_case("application/json"))
    {
        return Ended::NotOwned;
    }
    let length = head.content_length() as usize;
    if !read_body(client, buffer, length).await {
        return Ended::ClientGone;
    }
    let body: Json = match serde_json::from_slice(&buffer[..length]) {
        Ok(Json::Object(values)) => Json::Object(values),
        _ => return Ended::NotOwned,
    };
    let Some(writer) = shared.writer() else {
        return Ended::NotOwned;
    };
    let ended = if another_brain(head, shared) {
        response(409, &brain_changed(), client_closes)
    } else {
        let root = shared.mirror.brain().to_path_buf();
        let ran = tokio::task::spawn_blocking(move || {
            crate::operation_void::run(&writer, body, root, now(), Box::new(door::new_id))
        })
        .await;
        match ran {
            Ok(Ok(crate::operation_void::Decision::Answered(body))) => {
                response(200, &body, client_closes)
            }
            Ok(Ok(crate::operation_void::Decision::Forward(_))) => Ended::NotOwned,
            Ok(Err(error)) => write_refused(error, client_closes),
            Err(error) => write_refused(
                WriteError::Refused {
                    detail: format!("the operation failed: {error}"),
                },
                client_closes,
            ),
        }
    };
    if !matches!(ended, Ended::NotOwned) {
        buffer.drain(..length);
        *still_unread = false;
    }
    ended
}

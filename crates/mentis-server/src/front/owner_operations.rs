//! Streaming owner API writes that are neither posts nor governance.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use mentis_record::pyjson::{Py, dict};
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
    core: bool,
) -> Ended {
    let path = target.split('?').next().unwrap_or(target);
    let timer = path.strip_prefix("/api/timers/").and_then(|rest| {
        let mut bits = rest.split('/');
        match (bits.next(), bits.next(), bits.next(), bits.next()) {
            (Some(post), Some(block), Some("marks"), None)
                if !post.is_empty() && !block.is_empty() =>
            {
                Some((post.to_owned(), block.to_owned()))
            }
            _ => None,
        }
    });
    if (path != "/api/operations/void" && timer.is_none())
        || head.get("Expect").is_some()
        || head.has_value("Transfer-Encoding")
        || !head.has_value("Content-Length")
        || head.content_length() == 0
        || head.content_length() > BODY_LOOK
    {
        return Ended::NotOwned;
    }
    let length = head.content_length() as usize;
    if !read_body(client, buffer, length).await {
        return Ended::ClientGone;
    }
    let is_json = head
        .get("Content-Type")
        .and_then(|value| value.split(';').next())
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("application/json"));
    if !is_json {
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
    let body: Json = match serde_json::from_slice(&buffer[..length]) {
        Ok(Json::Object(values)) => Json::Object(values),
        _ if !core => return Ended::NotOwned,
        _ => {
            buffer.drain(..length);
            *still_unread = false;
            return response(
                400,
                &dict([
                    ("error", Py::str("the body is not JSON")),
                    ("kind", Py::str("BadRequest")),
                ]),
                client_closes,
            );
        }
    };
    let Some(writer) = shared.writer() else {
        return Ended::NotOwned;
    };
    let ended = if another_brain(head, shared) {
        response(409, &brain_changed(), client_closes)
    } else {
        let root = shared.mirror.brain().to_path_buf();
        if let Some((post, block)) = timer {
            if post == "about" {
                buffer.drain(..length);
                *still_unread = false;
                return response(
                    400,
                    &dict([
                        ("error", Py::str("time spent is GET /api/timers/about/<ref>")),
                        ("kind", Py::str("_BadRequest")),
                    ]),
                    client_closes,
                );
            }
            let bundle = match shared.context.window.bundle() {
                Ok(bundle) => Arc::new(bundle),
                Err(_) => return Ended::NotOwned,
            };
            let window = shared.context.window.clone();
            let ran = tokio::task::spawn_blocking(move || {
                crate::timer_writes::run(
                    &writer,
                    post,
                    block,
                    body,
                    root,
                    now(),
                    Box::new(door::new_id),
                    window,
                    bundle,
                )
            })
            .await;
            match ran {
                Ok(Ok(crate::timer_writes::Decision::Answered(answer))) => {
                    response(answer.status, &answer.body, client_closes)
                }
                Ok(Ok(crate::timer_writes::Decision::Forward(_))) => Ended::NotOwned,
                Ok(Err(error)) => write_refused(error, client_closes),
                Err(error) => write_refused(
                    WriteError::Refused {
                        detail: format!("the operation failed: {error}"),
                    },
                    client_closes,
                ),
            }
        } else {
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
        }
    };
    if !matches!(ended, Ended::NotOwned) {
        buffer.drain(..length);
        *still_unread = false;
    }
    ended
}

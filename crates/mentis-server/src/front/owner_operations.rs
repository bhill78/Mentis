//! Streaming owner API writes that are neither posts nor governance.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use mentis_record::pyjson::{self, Py, dict};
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

/// `_Handler.FAILURE_WORDS`: production's answer to a request whose handler raised.
const FAILURE_WORDS: &str = "This server failed while handling this request, so the result \
    is unknown. It may still have done it: check the record before repeating it.";

/// A body as production's `do_POST` takes it: `json.loads(raw or b"{}")`, unguarded.
enum Sent {
    Body(Json),
    /// `json.loads` raised, with this exception: production's own 500.
    Raised(&'static str),
    /// Python reads it and this can't hold it.
    Unheld,
}

fn sent(raw: &[u8]) -> Sent {
    if raw.is_empty() {
        return Sent::Body(Json::Object(serde_json::Map::new()));
    }
    // `json.detect_encoding`: UTF-16 and UTF-32 are read by their BOM or their zero bytes.
    if raw.starts_with(&[0xff, 0xfe])
        || raw.starts_with(&[0xfe, 0xff])
        || raw.iter().take(2).any(|byte| *byte == 0)
    {
        return Sent::Unheld;
    }
    let raw = raw.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(raw);
    let Ok(text) = std::str::from_utf8(raw) else {
        // `surrogatepass` lets an encoded surrogate through, which a `str` here can't hold.
        let surrogate = raw
            .windows(2)
            .any(|pair| pair[0] == 0xed && (0xa0..=0xbf).contains(&pair[1]));
        return if surrogate {
            Sent::Unheld
        } else {
            Sent::Raised("UnicodeDecodeError")
        };
    };
    if pyjson::loads(text).is_some() {
        return serde_json::from_str(text).map_or(Sent::Unheld, Sent::Body);
    }
    // What that reader gives up on without Python raising: lone surrogates and deep nesting.
    let deep = text.bytes().filter(|b| matches!(b, b'[' | b'{')).count() > 200;
    if deep || serde_json::from_str::<serde::de::IgnoredAny>(text).is_ok() {
        Sent::Unheld
    } else {
        Sent::Raised("JSONDecodeError")
    }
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
        || head.content_length() > BODY_LOOK
    {
        return Ended::NotOwned;
    }
    let length = head.content_length() as usize;
    if !read_body(client, buffer, length).await {
        return Ended::ClientGone;
    }
    if another_brain(head, shared) {
        buffer.drain(..length);
        *still_unread = false;
        return response(409, &brain_changed(), client_closes);
    }
    let is_json = head
        .get("Content-Type")
        .and_then(|value| value.split(';').next())
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("application/json"));
    if length > 0 && !is_json {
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
    let body = match sent(&buffer[..length]) {
        Sent::Body(body) => body,
        Sent::Unheld => return Ended::NotOwned,
        Sent::Raised(kind) => {
            buffer.drain(..length);
            *still_unread = false;
            return response(
                500,
                &dict([("error", Py::str(FAILURE_WORDS)), ("kind", Py::str(kind))]),
                true,
            );
        }
    };
    let Some(writer) = shared.writer() else {
        return Ended::NotOwned;
    };
    let ended = {
        let root = shared.mirror.brain().to_path_buf();
        if let Some((post, block)) = timer {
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
                Ok(Ok(crate::operation_void::Decision::Raised(body))) => {
                    response(400, &body, client_closes)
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

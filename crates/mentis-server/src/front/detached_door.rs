//! `POST /api/detached/{op}/report` (M3, `MENTIS_RUST_WRITES=detached_report`): a detached
//! helper's one report, taken in the writer's job (`crate::detached::report`), and the resumed
//! work started natively once it is durable.
//!
//! **The one-time token in the body is the caller's whole authority**, so the route asks no owner
//! session, on a loopback front or an exposed one (Python's `_owner_refused` exempts it). Every
//! case that isn't "answer" sends the request on byte for byte, as `session_door.rs` does: a
//! request Python would refuse before its route (a Host it doesn't answer, an Origin to judge, a
//! worker grant, no `X-Mentis-Client`, another Brain named, a body that isn't JSON) and
//! everything the job forwards, which wrote nothing.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use mentis_record::pyjson::{self, Py};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;

use super::answers::{self, Written};
use super::checks;
use super::door::{Door, read_body};
use super::head::Head;
use super::{Shared, say};
use crate::turns;

/// Past it, the body isn't read here.
const BODY_MOST: u64 = 256 * 1024;

/// The operation `/api/detached/{op}/report` names (`detached.report_path`).
pub fn operation_of(path: &str) -> Option<&str> {
    let operation = path
        .strip_prefix("/api/detached/")?
        .strip_suffix("/report")?;
    let rest = operation.strip_prefix("opr-")?;
    (!rest.is_empty() && rest.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
        .then_some(operation)
}

/// What Python's `do_POST` and `_api` would refuse before the route, and what this can't read.
fn refused_first(head: &Head, target: &str, shared: &Shared) -> Option<&'static str> {
    if target.contains('?')
        || head.get("Expect").is_some()
        || head.get("Transfer-Encoding").is_some()
        || head.refusal.is_some()
        || !head.has_value("Content-Length")
    {
        return Some("framing");
    }
    let length = head.content_length();
    if length == 0 || length > BODY_MOST {
        return Some("framing");
    }
    if !checks::host_allowed(head.get("Host"), &shared.allowed_hosts) {
        return Some("host");
    }
    if head.get("Origin").is_some() {
        return Some("an origin to judge");
    }
    if head.get(checks::GRANT_HEADER).is_some() {
        return Some("a worker grant presented");
    }
    if head.get(checks::CLIENT_HEADER) != Some("1") {
        return Some("no client header");
    }
    if head.get("X-Mentis-Brain").is_some() {
        return Some("a Brain named");
    }
    let content_type = head.get("Content-Type").unwrap_or("");
    let content_type = content_type.split(';').next().unwrap_or("");
    if !content_type
        .trim_matches(|c: char| c.is_ascii_whitespace())
        .eq_ignore_ascii_case("application/json")
    {
        return Some("content type");
    }
    None
}

/// `Forward` unless the job answers the report, then its whole answer.
#[allow(clippy::too_many_arguments)]
pub(super) async fn answer(
    client: &mut TcpStream,
    head: &Head,
    target: &str,
    operation: &str,
    buffer: &mut Vec<u8>,
    still_unread: &mut bool,
    shared: &Shared,
    client_closes: bool,
) -> Door {
    if let Some(why) = refused_first(head, target, shared) {
        return Door::Forward(why);
    }
    let length = head.content_length() as usize;
    if !read_body(client, buffer, length).await {
        return Door::Forward("body not whole");
    }
    let Some(body) = std::str::from_utf8(&buffer[..length])
        .ok()
        .and_then(pyjson::loads)
        .filter(Py::is_dict)
    else {
        return Door::Forward("a body that isn't a JSON object");
    };
    let window = shared.context.window.clone();
    let Ok(bundle) = window.bundle() else {
        return Door::Forward("a render bundle Python words");
    };
    let Some(writer) = shared.writer() else {
        return Door::Forward("no writer");
    };
    let operation = operation.to_owned();
    let ran = tokio::task::spawn_blocking({
        let window = Arc::clone(&window);
        move || {
            writer.run(move |tx| {
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0.0, |since| since.as_secs_f64());
                let mut next = super::door::new_id;
                let token = || None;
                let mut world = turns::World {
                    now,
                    new_id: &mut next,
                    window: &window,
                    bundle: &bundle,
                    report_at: None,
                    token: &token,
                    offers: None,
                    exact: None,
                    job_nodes: None,
                };
                let root = window.root();
                crate::detached::report(tx, root, &operation, &body, &mut world)
            })
        }
    })
    .await;
    let reported = match ran {
        Ok(Ok(reported)) => reported,
        Ok(Err(e)) => {
            if super::door::writer_busy(&e) {
                say(&format!(
                    "a detached report's writer is busy, so it is answered busy: {e}"
                ));
                return Door::Busy(super::door::WRITER_BUSY);
            }
            match crate::leases::forwarded(&e) {
                Some(why) => say(&format!("a detached report forwards: {why}")),
                None => say(&format!(
                    "a detached report's job failed, so it forwards: {e}"
                )),
            }
            return Door::Forward("the write job forwarded");
        }
        Err(_) => {
            say("the detached report job panicked");
            return Door::Forward("the write job panicked");
        }
    };
    // Durable: what it resumed starts whether or not the helper is still there to be told.
    if let Some(asked) = reported.dispatch {
        match shared.writer() {
            Some(writer) => super::dispatch::hand_off_asked(shared, writer, asked),
            None => say(&format!(
                "the start of {} was recorded but not made: no writer",
                asked.expectation
            )),
        }
    }
    let answered: Written = answers::send_json(
        reported.answer.status,
        &reported.answer.body.dumps(),
        false,
        client_closes,
    );
    buffer.drain(..length);
    *still_unread = false;
    if client.write_all(&answered.bytes).await.is_err() {
        return Door::ClientGone;
    }
    Door::Answered {
        closes: answered.closes,
    }
}

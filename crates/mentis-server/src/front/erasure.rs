//! The door of the owner's permanent deletion: `POST /fluid/api/conversations/<id>/delete` and
//! `/cleanup` (`fluid.commands.handle_post` for those two), over
//! [`crate::conversation_erasure`]. The same door as the Fluid post commands (`front::post`): the
//! owner's gate and `_door_refused` were asked before this, a wrong `X-Mentis-Brain` is refused,
//! and with Python attached it answers only when `MENTIS_RUST_WRITES` names `erasure` (Python keeps
//! caches of content by id that only its own deletion clears).
//!
//! After a deletion's answer, one cleanup attempt and then the retry of earlier ones run once on a
//! thread this request starts (`erasure._cleanup_soon`): bounded, never a poller.

use std::path::Path;

use mentis_ops::window::reads::change_cursor;
use mentis_record::write::{WriteError, Writer};
use mentis_record::{Flow, Param};
use serde_json::Value as Json;
use tokio::net::TcpStream;

use super::Shared;
use super::door::{self, read_body};
use super::grants::BODY_LOOK;
use super::head::Head;
use super::post::{Ended, another_brain, brain_changed, position, response, write_refused};
use crate::artifacts::{R, Rec};
use crate::conversation_erasure::{self as erasure, Clock, Flight, Outcome, WorkCheck};

/// The `MENTIS_RUST_WRITES` family that opts a front with Python attached into these commands.
const FAMILY: &str = "erasure";

/// Whether any work was ever recorded in the Conversation (`conversation_commands`' Trash rule):
/// a request, a run started or a session started there.
const WORK_HERE: &str = "SELECT 1 FROM operational WHERE conversation = ?1 AND act IN ('expectation-recorded','execution-started','manual-session-started') LIMIT 1";

pub const STATEMENTS: [&str; 1] = [WORK_HERE];

fn work_here(rec: &mut Rec<'_, '_>, cid: &str) -> R<bool> {
    let mut any = false;
    rec.tx.query(WORK_HERE, &[Param::Text(cid)], &mut |_| {
        any = true;
        Ok(Flow::Stop)
    })?;
    Ok(any)
}

/// Trash's work check as the native Trash decides it: a Conversation with no request, run or
/// session ever recorded in it has nothing in flight by every predicate of Python's walk
/// (`Conversations._flight`); one with work recorded is not answered here.
struct NoWorkRecorded;

impl WorkCheck for NoWorkRecorded {
    fn read(&mut self, writer: &Writer, root: &Path, cid: &str) -> Result<Result<Flight, &'static str>, WriteError> {
        let (job_root, job_cid) = (root.to_path_buf(), cid.to_owned());
        let worked = writer.run(move |tx| {
            let mut rec = Rec::new(tx, &job_root);
            match work_here(&mut rec, &job_cid) {
                Ok(any) => Ok(any),
                Err(crate::artifacts::Stop::Write(e)) => Err(e),
                Err(crate::artifacts::Stop::Forward(why)) => Err(WriteError::Refused { detail: why.into() }),
            }
        })?;
        if worked {
            return Ok(Err("Trash's work check for a Conversation with work recorded in it"));
        }
        let cid = cid.to_owned();
        Ok(Ok(Flight {
            running: 0,
            waiting: 0,
            pending: 0,
            words: String::new(),
            // inside the write: still nothing recorded (else the check is read again, outside)
            unchanged: Box::new(move |scope| {
                let mut any = false;
                scope.query(WORK_HERE, &[Param::Text(&cid)], &mut |_| {
                    any = true;
                    Ok(Flow::Stop)
                })?;
                Ok(!any)
            }),
        }))
    }
}

fn now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |elapsed| elapsed.as_secs_f64())
}

/// One deletion or cleanup, answered.
#[allow(clippy::too_many_arguments)]
pub(super) async fn command(
    client: &mut TcpStream,
    head: &Head,
    verb: &'static str,
    cid: String,
    buffer: &mut Vec<u8>,
    still_unread: &mut bool,
    shared: &Shared,
    client_closes: bool,
    core: bool,
) -> Ended {
    if head.get("Expect").is_some()
        || head.has_value("Transfer-Encoding")
        || !head.has_value("Content-Length")
        || head.content_length() > BODY_LOOK
        || (head.content_length() > 0
            && head
                .get("Content-Type")
                .and_then(|value| value.split(';').next())
                .is_none_or(|value| !value.trim().eq_ignore_ascii_case("application/json")))
    {
        return Ended::NotOwned;
    }
    let length = head.content_length() as usize;
    if !read_body(client, buffer, length).await {
        return Ended::ClientGone;
    }
    let body: Json = if length == 0 {
        Json::Object(serde_json::Map::new())
    } else {
        match serde_json::from_slice(&buffer[..length]) {
            Ok(value) => value,
            Err(_) => return Ended::NotOwned,
        }
    };
    if !body.is_object() || !(core || shared.writes(FAMILY)) {
        return Ended::NotOwned;
    }
    let Some(writer) = shared.writer() else {
        return Ended::NotOwned;
    };
    if another_brain(head, shared) {
        buffer.drain(..length);
        *still_unread = false;
        return response(409, &brain_changed(), client_closes);
    }
    let root = shared.mirror.brain().to_path_buf();
    let ran = tokio::task::spawn_blocking(move || {
        let mut clock = Clock::new(now, door::new_id);
        let (outcome, committed) = if verb == erasure::CLEANUP {
            (erasure::cleanup_command(&writer, &root, &cid, &body, &mut clock)?, false)
        } else {
            erasure::delete_command(&writer, &root, &cid, &body, &mut NoWorkRecorded, &mut clock)?
        };
        let at = writer.run(position)?;
        if committed {
            // THE REQUEST DOES NOT WAIT FOR PHYSICAL CLEANUP: once, after the answer
            let by = body
                .get("author")
                .and_then(Json::as_str)
                .map(|s| crate::fluid_commands::py_strip(s).to_owned())
                .unwrap_or_default();
            let (writer, root, cid, mut clock) = (writer.clone(), root.clone(), cid.clone(), clock.clone());
            let _ = std::thread::Builder::new()
                .name("erasure-cleanup".into())
                .spawn(move || erasure::after(&writer, &root, &cid, &by, &mut clock));
        }
        Ok::<_, WriteError>((outcome, committed || verb == erasure::CLEANUP, at))
    })
    .await;
    let ended = match ran {
        Ok(Ok((Outcome::Answer(status, mut answer), cursor, at))) => {
            if status == 200 && cursor {
                answer.set("cursor", change_cursor(at));
            }
            response(status, &answer, client_closes)
        }
        Ok(Ok((Outcome::Unowned(_), _, _))) => Ended::NotOwned,
        Ok(Err(error)) => write_refused(error, client_closes),
        Err(error) => write_refused(
            WriteError::Refused {
                detail: format!("the command failed: {error}"),
            },
            client_closes,
        ),
    };
    if !matches!(ended, Ended::NotOwned) {
        buffer.drain(..length);
        *still_unread = false;
    }
    ended
}


//! The door of the owner's permanent deletion: `POST /fluid/api/conversations/<id>/delete` and
//! `/cleanup` (`fluid.commands.handle_post` for those two), over
//! [`crate::conversation_erasure`]. The same door as the Fluid post commands (`front::post`): the
//! owner's gate and `_door_refused` were asked before this, a wrong `X-Mentis-Brain` is refused,
//! and with Python attached it answers only when `MENTIS_RUST_WRITES` names `erasure` (Python keeps
//! caches of content by id that only its own deletion clears).
//!
//! After a deletion's answer, one cleanup attempt and then the retry of earlier ones run once on a
//! thread this request starts (`erasure._cleanup_soon`): bounded, never a poller.

use mentis_ops::window::reads::change_cursor;
use mentis_record::write::WriteError;
use serde_json::Value as Json;
use tokio::net::TcpStream;

use super::Shared;
use super::door;
use super::head::Head;
use super::post::{
    BodyRead, Ended, NotAnObject, here_of, position, read_json_object_body, response, serde_body,
    write_refused,
};
use crate::conversation_erasure::{self as erasure, Clock, Outcome};

/// The `MENTIS_RUST_WRITES` family that opts a front with Python attached into these commands.
const FAMILY: &str = "erasure";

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
    // the framing, wrong-Brain, 415 and JSON object checks every Fluid command answers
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
    let Some(body) = serde_body(&buffer[..length]) else {
        return Ended::NotOwned;
    };
    let Some(writer) = shared.writer() else {
        return Ended::NotOwned;
    };
    let root = shared.mirror.brain().to_path_buf();
    // What only this door observes of the work there, as Trash adds it (`in_flight`,
    // `dispatching_now`); a cleanup asks none of it.
    let here = if verb == erasure::CLEANUP {
        Default::default()
    } else {
        match here_of(shared, &cid).await {
            Ok(here) => here,
            Err(why) => {
                buffer.drain(..length);
                *still_unread = false;
                return write_refused(why, client_closes);
            }
        }
    };
    let ran = tokio::task::spawn_blocking(move || {
        let mut clock = Clock::new(now, door::new_id);
        let (outcome, committed) = if verb == erasure::CLEANUP {
            (erasure::cleanup_command(&writer, &root, &cid, &body, &mut clock)?, false)
        } else {
            erasure::delete_command(&writer, &root, &cid, &body, &here, &mut clock)?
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


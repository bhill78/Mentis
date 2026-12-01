//! `POST /api/artifacts` (`_Handler._stage`, `artifacts.stage`): the bytes a browser attaches,
//! held and not recorded. A post that names them makes them a submission (`agent_post`); until
//! then nothing in the record says anybody sent anything, and the bytes are served to nobody.
//!
//! The refusals are Python's, in its order: the Host, the owner, the Brain the page was opened
//! on, a worker's grant (which returns bytes through `return_artifact`), the upload header, the
//! length. Origin and framing are the connection's own checks.

use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;

use mentis_record::pyjson::{Py, dict};

use super::Shared;
use super::answers::{self, Written};
use super::checks;
use super::door::read_body;
use super::head::Head;
use super::post::{Ended, another_brain, brain_changed};
use crate::artifacts::MAX_BYTES;

pub const PATH: &str = "/api/artifacts";
/// The write family that opts a front with Python attached into staging natively.
const FAMILY: &str = "artifacts";
/// `_artifact_headers`.
const HEADERS: [(&str, &str); 4] = [
    ("X-Content-Type-Options", "nosniff"),
    (
        "Content-Security-Policy",
        "sandbox; default-src 'none'; img-src data:; style-src 'unsafe-inline'",
    ),
    ("Cross-Origin-Resource-Policy", "same-origin"),
    ("Referrer-Policy", "no-referrer"),
];
const CONTINUE: &[u8] = b"HTTP/1.1 100 Continue\r\n\r\n";

fn send(status: u16, body: &Py, body_unread: bool, client_closes: bool) -> Written {
    answers::send_with_headers(
        status,
        "application/json",
        body.dumps().as_bytes(),
        body_unread,
        client_closes,
        &HEADERS,
    )
}

fn error(words: impl Into<String>) -> Py {
    dict([("error", Py::Str(words.into()))])
}

/// What refuses an upload before its bytes are read, and how many bytes it says it has.
fn refusal(head: &Head, shared: &Shared) -> Result<usize, (u16, Py)> {
    if head.has_value(checks::GRANT_HEADER) {
        return Err((
            403,
            error("a worker returns bytes through return_artifact, not here"),
        ));
    }
    if head.get("X-Mentis-Upload") != Some("1") {
        return Err((400, error("missing X-Mentis-Upload")));
    }
    if !head.has_value("Content-Length") {
        return Err((411, error("a Content-Length is required")));
    }
    let length = head.content_length();
    if length > MAX_BYTES as u64 {
        return Err((413, error(format!("{length} bytes is over the {MAX_BYTES} cap"))));
    }
    Ok(length as usize)
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn post(
    client: &mut TcpStream,
    head: &Head,
    buffer: &mut Vec<u8>,
    still_unread: &mut bool,
    shared: &Shared,
    client_closes: bool,
    core: bool,
) -> Ended {
    // A length this can't count, or a framing nothing here decodes, is the connection's to refuse
    // or Python's.
    if (!core && !shared.writes(FAMILY)) || head.has_value("Transfer-Encoding") {
        return Ended::NotOwned;
    }
    let unread = head.content_length() > 0;
    let host = head.get("Host");
    let early = if !checks::host_allowed(host, &shared.allowed_hosts) {
        Some(answers::refused_host(host, unread))
    } else if !shared.owner_write.admits_write(head) {
        Some(answers::owner_required(false))
    } else if another_brain(head, shared) {
        Some(send(409, &brain_changed(), unread, client_closes))
    } else {
        None
    };
    let (early, length) = match early {
        Some(answer) => (Some(answer), 0),
        None => match refusal(head, shared) {
            Ok(length) => (None, length),
            Err((status, body)) => (Some(send(status, &body, unread, client_closes)), 0),
        },
    };
    if head.expects_continue() && client.write_all(CONTINUE).await.is_err() {
        return Ended::ClientGone;
    }
    if let Some(answer) = early {
        super::connection::discard(client, buffer, head, still_unread).await;
        return Ended::Answered(answer);
    }
    if !read_body(client, buffer, length).await {
        return Ended::ClientGone;
    }
    let data: Vec<u8> = buffer.drain(..length).collect();
    *still_unread = false;
    let claimed = head.get("Content-Type").map(str::to_owned);
    let root = shared.mirror.brain().to_path_buf();
    let staged = tokio::task::spawn_blocking(move || {
        crate::artifacts::stage(&root, &data, claimed.as_deref())
    })
    .await;
    match staged {
        Ok(Ok(body)) => Ended::Answered(send(200, &body, false, client_closes)),
        Ok(Err(words)) => Ended::Answered(send(400, &error(words), false, client_closes)),
        Err(_) => Ended::Answered(send(
            400,
            &error("the bytes could not be held"),
            false,
            client_closes,
        )),
    }
}

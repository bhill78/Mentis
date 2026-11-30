//! `POST /api/worker/session` (M3, `MENTIS_RUST_WRITES=session_grant`): a hand-started session's
//! grant, issued in the writer's job (`crate::session_grant`).
//!
//! **Every case that isn't "answer" sends the request on byte for byte**, as `door.rs` does: a
//! request Python would refuse before its route (a Host it doesn't answer, a worker grant
//! presented, no `X-Mentis-Client`, another Brain named, a body that isn't JSON) and everything
//! the job forwards. **A forward is decided before the job commits, never after**: Python is asked
//! to hold the grant inside the job, and a grant it took whose job then failed is given back
//! before the request is forwarded.

use std::io::{Read, Write};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tokio::net::TcpStream;

use super::answers::{self, Written};
use super::checks;
use super::door::{Door, read_body};
use super::head::Head;
use super::{Shared, say};
use crate::launch::SECRET_HEADER;
use crate::session_grant::{self, Adoption, Asked};

/// The route.
pub const PATH: &str = "/api/worker/session";
/// Python's side of the hand-over (`web.SESSION_ADOPT_PATH`).
const ADOPT_PATH: &str = "/private/grants/session";
/// How long Python may take to hold a grant, connect included. The job holds the writer meanwhile;
/// past it the job forwards.
const ADOPT_WITHIN: Duration = Duration::from_millis(1500);
/// Past it, the body isn't read here.
const BODY_MOST: u64 = 64 * 1024;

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
    // AN EXPOSED SERVER HANDS OUT NO SESSION GRANT WITHOUT THE OWNER (server readiness): Python's
    // `_owner_refused` asks a live owner session of this route there, and so the whole of it is
    // Python's to decide. A loopback front (`owner` is `None`) is unchanged.
    if shared.owner.is_some() {
        return Some("an exposed server");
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

/// `Forward` unless the job issues the grant, then its whole answer.
pub(super) async fn answer(
    client: &mut TcpStream,
    head: &Head,
    target: &str,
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
    let asked = match session_grant::asked(&buffer[..length]) {
        Ok(asked) => asked,
        Err(why) => return Door::Forward(why),
    };
    let Some(writer) = shared.writer() else {
        return Door::Forward("no writer");
    };
    let (upstream, secret) = (shared.upstream, shared.secret.clone());
    let adopted: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let held = adopted.clone();
    let ran = tokio::task::spawn_blocking(move || {
        let ran = writer.run(move |tx| job(tx, &asked, upstream, &secret, &held));
        (ran, upstream)
    })
    .await;
    let taken = adopted.lock().map(|g| g.clone()).unwrap_or(None);
    let (status, body) = match ran {
        Ok((Ok(session_grant_answer), _)) => (
            session_grant_answer.status,
            session_grant_answer.body.dumps(),
        ),
        Ok((Err(e), upstream)) => {
            if let Some(token) = taken {
                let secret = shared.secret.clone();
                let _ = tokio::task::spawn_blocking(move || drop_grant(upstream, &secret, &token))
                    .await;
            }
            if super::door::writer_busy(&e) {
                say(&format!("a session grant's writer is busy, so it is answered busy: {e}"));
                return Door::Busy(super::door::WRITER_BUSY);
            }
            match session_grant::forwarded(&e) {
                Some(why) => say(&format!("a session grant forwards: {why}")),
                None => say(&format!(
                    "a session grant's job failed, so it forwards: {e}"
                )),
            }
            return Door::Forward("the write job forwarded");
        }
        Err(_) => {
            say("the session grant job panicked");
            return Door::Forward("the write job panicked");
        }
    };
    let answered: Written = answers::send_json(status, &body, false, client_closes);
    buffer.drain(..length);
    *still_unread = false;
    use tokio::io::AsyncWriteExt;
    if client.write_all(&answered.bytes).await.is_err() {
        return Door::ClientGone;
    }
    Door::Answered {
        closes: answered.closes,
    }
}

/// The job, its world made of the OS's randomness and name and of Python's hand-over.
fn job(
    tx: &mut mentis_record::write::Txn<'_>,
    asked: &Asked,
    upstream: SocketAddr,
    secret: &str,
    held: &Mutex<Option<String>>,
) -> Result<crate::leases::Answer, mentis_record::write::WriteError> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |since| since.as_secs_f64());
    let mut new_id = super::door::new_id;
    let mut token = || session_grant::token().unwrap_or_default();
    let mut uuid4 = || session_grant::uuid4().unwrap_or_default();
    let hostname = session_grant::hostname;
    let mut adopt = |a: &Adoption| {
        if a.token.len() != 43 || a.execution.len() != 36 {
            return Err("no randomness from the OS");
        }
        // Held as taken before the answer is read: one Python took but didn't say so is given
        // back too.
        if let Ok(mut h) = held.lock() {
            *h = Some(a.token.clone());
        }
        adopt(upstream, secret, a)
    };
    let mut world = session_grant::World {
        now,
        new_id: &mut new_id,
        token: &mut token,
        uuid4: &mut uuid4,
        hostname: &hostname,
        adopt: &mut adopt,
    };
    session_grant::job(tx, asked, &mut world)
}

/// `POST` to Python's private port, with the boot secret: whether it answered `200 {"ok": true}`.
pub(super) fn private_post(upstream: SocketAddr, secret: &str, path: &str, body: &str) -> bool {
    let started = Instant::now();
    let left = || {
        ADOPT_WITHIN
            .saturating_sub(started.elapsed())
            .max(Duration::from_millis(1))
    };
    let Ok(mut python) = std::net::TcpStream::connect_timeout(&upstream, left()) else {
        return false;
    };
    let head = format!(
        "POST {path} HTTP/1.1\r\nHost: {upstream}\r\n{SECRET_HEADER}: {secret}\r\nContent-Type: \
         application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    if python.set_write_timeout(Some(left())).is_err()
        || python.write_all(head.as_bytes()).is_err()
        || python.write_all(body.as_bytes()).is_err()
    {
        return false;
    }
    let mut got = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        if python.set_read_timeout(Some(left())).is_err() || started.elapsed() >= ADOPT_WITHIN {
            return false;
        }
        match python.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => got.extend_from_slice(&chunk[..n]),
            Err(_) => return false,
        }
        if got.len() > 64 * 1024 {
            return false;
        }
    }
    let Some(end) = got.windows(4).position(|w| w == b"\r\n\r\n") else {
        return false;
    };
    let status_ok = got.starts_with(b"HTTP/1.0 200 ") || got.starts_with(b"HTTP/1.1 200 ");
    status_ok
        && serde_json::from_slice::<serde_json::Value>(&got[end + 4..]).ok()
            == Some(serde_json::json!({"ok": true}))
}

fn adopt(upstream: SocketAddr, secret: &str, a: &Adoption) -> Result<(), &'static str> {
    let body = serde_json::json!({
        "token": a.token, "execution": a.execution, "participant": a.participant,
        "runtime": a.runtime, "host": a.host, "host_defaulted": a.host_defaulted,
        "corpus": a.corpus,
    })
    .to_string();
    if private_post(upstream, secret, ADOPT_PATH, &body) {
        Ok(())
    } else {
        Err("Python did not hold the grant")
    }
}

/// Gives back a grant Python took for a job that didn't commit. Best effort: nobody was told it.
fn drop_grant(upstream: SocketAddr, secret: &str, token: &str) {
    let body = serde_json::json!({ "token": token }).to_string();
    if !private_post(upstream, secret, &format!("{ADOPT_PATH}/drop"), &body) {
        say("a session grant Python held for a job that didn't commit was not given back");
    }
}

//! `POST /api/worker/session` and `/end` (M3, `MENTIS_RUST_WRITES=session_grant`): a hand-started
//! session's grant, issued in the writer's job (`crate::session_grant`), and given back.
//!
//! **THE FRONT'S TABLE IS THE SESSION'S ONLY GRANT.** A grant issued here is held in
//! [`NativeGrants`] alone, as a natively dispatched run's is; Python never holds it. A call the
//! front still forwards under it carries it for that one call (`X-Mentis-Native-Grant`,
//! `web._handed_grant`), and a forwarded call that may ask whether a session's grant is held is
//! told which sessions this front holds (`X-Mentis-Sessions-Held`), so Python neither issues a
//! second grant for one of them nor judges its leases ended. Its end (`/end`) is answered here and
//! nowhere else. A token this front doesn't hold is Python's, as before.
//!
//! **Every case that isn't "answer" sends the request on byte for byte**, as `door.rs` does: a
//! request Python would refuse before its route (a Host it doesn't answer, a worker grant
//! presented, no `X-Mentis-Client`, another Brain named, a body that isn't JSON) and everything
//! the job forwards. **A forward is decided before the job commits, never after**: the grant is
//! reserved inside the job (no call is admitted under it until it commits) and retired if the job
//! doesn't commit.

use std::io::{Read, Write};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::Value;
use tokio::net::TcpStream;

use super::answers::{self, Written};
use super::checks;
use super::door::{Door, read_body};
use super::head::Head;
use super::native_grants::{self, NativeGrants, Prepared};
use super::{Shared, say};
use crate::launch::SECRET_HEADER;
use crate::session_grant::{self, Adoption, Asked, Ending};

/// The route.
pub const PATH: &str = "/api/worker/session";
/// Giving a session's grant back (`web._routes`: `SESSION_ROUTE + "/end"`).
pub const END_PATH: &str = "/api/worker/session/end";
/// How long Python may take to answer a private post, connect included.
const PRIVATE_WITHIN: Duration = Duration::from_millis(1500);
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
    // Python's to decide. A loopback front (`owner` is `None`) is unchanged. (So no grant this
    // front holds was issued on an exposed server, and none is ended there.)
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

/// Whether the corpus a session named is this front's Brain as Python's
/// `str(pathlib.Path(asked).resolve()) != st.path` reads it: none named, the Brain's own path, or
/// an absolute path the filesystem resolves to the same place. Anything else (a relative path,
/// which Python resolves against its own working directory) is Python's to judge.
fn this_brain(asked: Option<&str>, shared: &Shared) -> bool {
    let Some(asked) = asked else {
        return true;
    };
    let brain = shared.mirror.brain();
    if asked == brain.to_string_lossy() {
        return true;
    }
    let asked = std::path::Path::new(asked);
    asked.is_absolute()
        && matches!(
            (std::fs::canonicalize(asked), std::fs::canonicalize(brain)),
            (Ok(a), Ok(b)) if a == b
        )
}

/// `Forward` unless the job issues (or ends) the grant, then its whole answer.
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
    let answered = if target == END_PATH {
        end(&buffer[..length], shared).await
    } else {
        issue(&buffer[..length], shared).await
    };
    let (status, body) = match answered {
        Ok(answered) => answered,
        Err(door) => return door,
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

/// A job's failure as the door says it: busy, or a forward with nothing written.
fn failed(e: &mentis_record::write::WriteError, what: &str) -> Door {
    if super::door::writer_busy(e) {
        say(&format!("{what}'s writer is busy, so it is answered busy: {e}"));
        return Door::Busy(super::door::WRITER_BUSY);
    }
    match session_grant::forwarded(e) {
        Some(why) => say(&format!("{what} forwards: {why}")),
        None => say(&format!("{what}'s job failed, so it forwards: {e}")),
    }
    Door::Forward("the write job forwarded")
}

/// `POST /api/worker/session`: the grant, issued in the job and held in this front's table.
async fn issue(body: &[u8], shared: &Shared) -> Result<(u16, String), Door> {
    let asked = session_grant::asked(body).map_err(Door::Forward)?;
    if !this_brain(asked.corpus.as_deref(), shared) {
        return Err(Door::Forward("a corpus Python resolves"));
    }
    let writer = shared.writer().ok_or(Door::Forward("no writer"))?;
    let brain = shared.mirror.brain().to_string_lossy().into_owned();
    let (native, mirror) = (shared.native_grants.clone(), shared.mirror.clone());
    let reserved: Arc<Mutex<Option<Prepared>>> = Arc::new(Mutex::new(None));
    let held = reserved.clone();
    let ran = tokio::task::spawn_blocking(move || {
        writer.run(move |tx| {
            // A live grant in Python's table (one Python issued) names the execution: Python's to
            // refuse.
            let python_holds = |execution: &str| mirror.session_held(execution);
            job(tx, &asked, &brain, &native, &python_holds, &held)
        })
    })
    .await;
    let reserved = reserved.lock().map(|mut g| g.take()).unwrap_or(None);
    match ran {
        Ok(Ok(answer)) => {
            // Committed: the grant is the session's from here, before it is told it, and it
            // outlives this request (it ends with the session, `end`).
            match reserved.as_ref().map(Prepared::activate) {
                Some(Ok(())) => {
                    if let Some(prepared) = &reserved {
                        prepared.keep();
                    }
                    Ok((answer.status, answer.body.dumps()))
                }
                Some(Err(why)) => {
                    say(&format!("a committed session grant could not be made live: {why}"));
                    Err(Door::Busy(super::door::WRITER_BUSY))
                }
                None => {
                    say("a session grant job committed without reserving its grant");
                    Err(Door::Busy(super::door::WRITER_BUSY))
                }
            }
        }
        Ok(Err(e)) => {
            if let Some(prepared) = reserved {
                prepared.revoke();
            }
            Err(failed(&e, "a session grant"))
        }
        Err(_) => {
            if let Some(prepared) = reserved {
                prepared.revoke();
            }
            say("the session grant job panicked");
            Err(Door::Forward("the write job panicked"))
        }
    }
}

/// The issue job, its world made of the OS's randomness and name and of this front's grant table.
fn job(
    tx: &mut mentis_record::write::Txn<'_>,
    asked: &Asked,
    brain: &str,
    native: &NativeGrants,
    python_holds: &dyn Fn(&str) -> bool,
    held: &Mutex<Option<Prepared>>,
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
        if python_holds(&a.execution) {
            return Err("a live grant holds that execution");
        }
        let grant = native_grants::session_grant(
            brain,
            &a.execution,
            &a.participant,
            &a.runtime,
            &a.host,
        );
        let prepared = native
            .prepare_session(grant, a.token.clone())
            .map_err(|_| "a live grant holds that execution")?;
        // A job retried by the writer reserves again: the earlier reservation goes first.
        if let Ok(mut h) = held.lock() {
            if let Some(earlier) = h.replace(prepared) {
                earlier.revoke();
            }
        }
        Ok(())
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

/// `POST /api/worker/session/end` for a grant this front holds: `{"ok": true, "ended": execution}`,
/// with its end and its leases' release recorded in one writer job, then retired. No call is
/// admitted under it while that runs. A busy writer leaves the grant live and answers busy, so the
/// session can ask again and nothing it holds was given up unrecorded. Any other token, and any
/// body this doesn't read as Python does, is Python's.
async fn end(body: &[u8], shared: &Shared) -> Result<(u16, String), Door> {
    let Ok(Value::Object(payload)) = serde_json::from_slice::<Value>(body) else {
        return Err(Door::Forward("json"));
    };
    // `str(payload.get("corpus") or "")`, checked before anything is ended.
    let corpus = match payload.get("corpus") {
        None | Some(Value::Null) => None,
        Some(Value::String(c)) if c.is_empty() => None,
        Some(Value::String(c)) => Some(c.as_str()),
        Some(_) => return Err(Door::Forward("corpus")),
    };
    if !this_brain(corpus, shared) {
        return Err(Door::Forward("a corpus Python resolves"));
    }
    // `str(payload.get("grant") or "")`: a token is text; anything else is no grant held here.
    let Some(Value::String(token)) = payload.get("grant") else {
        return Err(Door::Forward("no session grant held here"));
    };
    let key = native_grants::key_of(token);
    let native = shared.native_grants.clone();
    let Some(grant) = native.ending_session(&key) else {
        return Err(Door::Forward("no session grant held here"));
    };
    let identity = grant.identity.clone().unwrap_or_default();
    let ending = match (identity.instance, identity.participant, identity.runtime) {
        (Some(execution), Some(participant), Some(runtime)) => Ending {
            execution,
            participant,
            runtime,
        },
        _ => {
            // Never minted so (`session_grant`): retired, and Python says it ended nothing.
            native.ended(&key);
            return Err(Door::Forward("a session grant with no identity"));
        }
    };
    let Some(writer) = shared.writer() else {
        native.not_ended(&key);
        return Err(Door::Busy(super::door::WRITER_BUSY));
    };
    let ran = tokio::task::spawn_blocking(move || {
        writer.run(move |tx| {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0.0, |since| since.as_secs_f64());
            let mut new_id = super::door::new_id;
            session_grant::end_job(tx, &ending, now, &mut new_id)
        })
    })
    .await;
    match ran {
        Ok(Ok(answer)) => {
            native.ended(&key);
            Ok((answer.status, answer.body.dumps()))
        }
        Ok(Err(e)) => {
            native.not_ended(&key);
            say(&format!("a session's end was not recorded, so it is answered busy: {e}"));
            Err(Door::Busy(super::door::WRITER_BUSY))
        }
        Err(_) => {
            native.not_ended(&key);
            say("the session end job panicked");
            Err(Door::Busy(super::door::WRITER_BUSY))
        }
    }
}

/// `POST` to Python's private port, with the boot secret: whether it answered `200 {"ok": true}`.
pub(super) fn private_post(upstream: SocketAddr, secret: &str, path: &str, body: &str) -> bool {
    let started = Instant::now();
    let left = || {
        PRIVATE_WITHIN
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
        if python.set_read_timeout(Some(left())).is_err() || started.elapsed() >= PRIVATE_WITHIN {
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

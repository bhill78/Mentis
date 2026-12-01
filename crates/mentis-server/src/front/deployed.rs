//! WHAT THE SERVER RUNS, as the kept work items' stage reads it (`stage.deployed_commit()`): the
//! commit Python's server started from, from its own `/api/server` (`code.commit`, else
//! `code.commit_why_not`). Asked once Python answers, then every [`AGAIN`]; until it has said,
//! work that recorded commits stays Python's to word.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value as Json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::launch::SECRET_HEADER;
use crate::work_items::KeptItems;
use crate::work_stage::Deployed;

/// How often it is asked again once known (a Python restarted under this front may run another
/// commit).
const AGAIN: Duration = Duration::from_secs(300);
/// How soon it is asked again while Python doesn't answer.
const RETRY: Duration = Duration::from_secs(5);
const LIMIT: Duration = Duration::from_secs(10);
const MOST: usize = 1 << 20;

/// Keep `kept` told what the server runs.
pub(crate) fn follow(upstream: SocketAddr, secret: String, kept: Arc<KeptItems>) {
    tokio::spawn(async move {
        loop {
            let wait = match ask(upstream, &secret).await {
                Some(deployed) => {
                    kept.set_deployed(deployed);
                    AGAIN
                }
                None => RETRY,
            };
            tokio::time::sleep(wait).await;
        }
    });
}

async fn ask(upstream: SocketAddr, secret: &str) -> Option<Deployed> {
    let request = format!(
        "GET /api/server HTTP/1.1\r\nHost: {upstream}\r\n{SECRET_HEADER}: {secret}\r\nConnection: close\r\n\r\n"
    );
    let answer = tokio::time::timeout(LIMIT, async {
        let mut stream = TcpStream::connect(upstream).await.ok()?;
        stream.write_all(request.as_bytes()).await.ok()?;
        let mut got = Vec::new();
        let mut chunk = [0u8; 16 * 1024];
        loop {
            let n = stream.read(&mut chunk).await.ok()?;
            if n == 0 {
                break;
            }
            got.extend_from_slice(&chunk[..n]);
            if got.len() > MOST {
                return None;
            }
            if whole(&got) {
                break;
            }
        }
        Some(got)
    })
    .await
    .ok()??;
    deployed_of(&answer)
}

/// The head and a body as long as its `Content-Length`.
fn whole(got: &[u8]) -> bool {
    let Some(end) = got.windows(4).position(|w| w == b"\r\n\r\n") else {
        return false;
    };
    let head = String::from_utf8_lossy(&got[..end]).to_ascii_lowercase();
    head.lines()
        .find_map(|l| l.strip_prefix("content-length:"))
        .and_then(|v| v.trim().parse::<usize>().ok())
        .is_some_and(|n| got.len() >= end + 4 + n)
}

/// `deployed_commit()` from an `/api/server` answer: `(code.commit, None)` when it names one,
/// else `(None, code.commit_why_not or "this server did not record its commit")`. `None` when
/// the answer can't say: not a 200, not JSON, or the owner-only short answer with no commit
/// (which doesn't carry the reason).
pub(crate) fn deployed_of(answer: &[u8]) -> Option<Deployed> {
    let end = answer.windows(4).position(|w| w == b"\r\n\r\n")?;
    let status = std::str::from_utf8(&answer[..end]).ok()?.lines().next()?;
    if status.split(' ').nth(1) != Some("200") {
        return None;
    }
    let json: Json = serde_json::from_slice(&answer[end + 4..]).ok()?;
    let code = json.get("code")?;
    let why = || match code.get("commit_why_not") {
        Some(Json::String(w)) if !w.is_empty() => Some(w.clone()),
        _ if json.get("process").is_some() => {
            Some("this server did not record its commit".to_owned())
        }
        _ => None,
    };
    match code.get("commit") {
        Some(Json::String(c)) if !c.is_empty() => Some((Some(c.clone()), None)),
        Some(Json::String(c)) => Some((Some(c.clone()), Some(why()?))),
        None | Some(Json::Null) => Some((None, Some(why()?))),
        Some(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(body: &str) -> Vec<u8> {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .into_bytes()
    }

    #[test]
    fn the_commit_python_started_from_or_why_not() {
        let full = r#"{"process": {"pid": 1}, "code": {"commit": "abc", "commit_why_not": null}}"#;
        assert_eq!(deployed_of(&answer(full)), Some((Some("abc".into()), None)));
        assert!(whole(&answer(full)));
        assert!(!whole(&answer(full)[..40]));
        let none = r#"{"process": {}, "code": {"commit": null, "commit_why_not": "not a git checkout"}}"#;
        assert_eq!(
            deployed_of(&answer(none)),
            Some((None, Some("not a git checkout".into())))
        );
        let silent = r#"{"process": {}, "code": {"commit": null, "commit_why_not": null}}"#;
        assert_eq!(
            deployed_of(&answer(silent)),
            Some((None, Some("this server did not record its commit".into())))
        );
        // the owner-only short answer says the commit, never why there is none
        let short = r#"{"code": {"commit": "abc"}, "owner_session_required": true}"#;
        assert_eq!(deployed_of(&answer(short)), Some((Some("abc".into()), None)));
        let short_none = r#"{"code": {"commit": null}, "owner_session_required": true}"#;
        assert_eq!(deployed_of(&answer(short_none)), None);
        assert_eq!(deployed_of(b"HTTP/1.1 503 Busy\r\nContent-Length: 2\r\n\r\n{}"), None);
        assert_eq!(deployed_of(&answer("not json")), None);
    }
}

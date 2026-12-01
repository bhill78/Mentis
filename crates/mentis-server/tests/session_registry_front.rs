//! A hand-started session's grant held by the front alone (M3, `session_grant`), through a real
//! front and a real Python server: issued and judged by the front, handed to Python for the one
//! call Python still answers, never issued twice by Python while the front holds it, and ended by
//! the front (its leases with it), after which nothing is admitted under it.

use std::io::{BufRead, BufReader};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use mentis_server::front::{self, Config};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const SECRET: &str = "session-registry-test-secret";

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn python() -> Command {
    let exe =
        std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON names the oracle");
    let mut c = Command::new(exe);
    c.current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8");
    c
}

/// Python's server over the test's Brain, holding the front's boot secret; ended when dropped.
struct Python {
    process: Child,
    address: SocketAddr,
}

impl Python {
    fn start(root: &Path, front: u16) -> Python {
        let mut process = python()
            .arg(repo_root().join("crates/mentis-server/tests/support/mirrored_upstream.py"))
            .arg(root)
            .arg(SECRET)
            .arg(format!("http://127.0.0.1:{front}"))
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut said = String::new();
        BufReader::new(process.stdout.take().unwrap())
            .read_line(&mut said)
            .unwrap();
        let port: u16 = said.trim().parse().expect("the port Python serves");
        Python {
            process,
            address: ([127, 0, 0, 1], port).into(),
        }
    }
}

impl Drop for Python {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

/// What reached Python through the relay: agent door calls, and calls to the session route.
#[derive(Default)]
struct Asked {
    worker: AtomicUsize,
    session: AtomicUsize,
}

/// A relay to Python that counts request lines by route, however the connection is reused.
async fn counted(upstream: SocketAddr, asked: Arc<Asked>) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((from, _)) = listener.accept().await {
            let asked = asked.clone();
            tokio::spawn(async move {
                let Ok(to) = TcpStream::connect(upstream).await else {
                    return;
                };
                let (mut client_read, mut client_write) = from.into_split();
                let (mut server_read, mut server_write) = to.into_split();
                let back = tokio::spawn(async move {
                    let _ = tokio::io::copy(&mut server_read, &mut client_write).await;
                });
                let lines: [(&[u8], &AtomicUsize); 3] = [
                    (b"POST /api/worker HTTP", &asked.worker),
                    (b"POST /api/worker/session HTTP", &asked.session),
                    (b"POST /api/worker/session/end HTTP", &asked.session),
                ];
                let longest = lines.iter().map(|(l, _)| l.len()).max().unwrap();
                let mut seen: Vec<u8> = Vec::new();
                let mut chunk = [0u8; 4096];
                loop {
                    let Ok(n) = client_read.read(&mut chunk).await else {
                        break;
                    };
                    if n == 0 {
                        break;
                    }
                    let carried = seen.len();
                    seen.extend_from_slice(&chunk[..n]);
                    for (line, count) in &lines {
                        // Only a line ending in what was just read: one ending in the carry was
                        // counted before.
                        let found = seen
                            .windows(line.len())
                            .enumerate()
                            .filter(|&(at, w)| w == *line && at + line.len() > carried)
                            .count();
                        count.fetch_add(found, Ordering::SeqCst);
                    }
                    // Keep only what a line split across reads could still need.
                    let keep = seen.len().min(longest - 1);
                    seen.drain(..seen.len() - keep);
                    if server_write.write_all(&chunk[..n]).await.is_err() {
                        break;
                    }
                }
                drop(server_write);
                let _ = back.await;
            });
        }
    });
    address
}

/// One request on its own connection: the status and the JSON body.
async fn post(
    front: SocketAddr,
    path: &str,
    grant: Option<&str>,
    extra: &str,
    body: Value,
) -> (u16, Value) {
    let body = body.to_string();
    let grant = grant.map_or(String::new(), |g| format!("X-Mentis-Worker: {g}\r\n"));
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: {front}\r\nX-Mentis-Client: 1\r\n{grant}{extra}\
         Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let mut stream = TcpStream::connect(front).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).await.unwrap();
    let answer = String::from_utf8(answer).unwrap();
    let status = answer.split(' ').nth(1).unwrap().parse().unwrap();
    let text = answer.split_once("\r\n\r\n").unwrap().1;
    (status, serde_json::from_str(text).unwrap_or_else(|_| json!(text)))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_grant_lives_in_the_front_alone_from_issue_to_end() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("session-registry-front-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let made = python()
        .arg("-c")
        .arg("import sys\nfrom mentis.api import create_corpus\ncreate_corpus(sys.argv[1]).close()")
        .arg(&root)
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    let dist = root.join("dist");
    std::fs::create_dir_all(&dist).unwrap();
    std::fs::write(dist.join("index.html"), "<index>").unwrap();
    let credential = root.parent().unwrap().join(format!(
        "{}.owner-auth.json",
        root.file_name().unwrap().to_string_lossy()
    ));
    std::fs::write(&credential, r#"{"format":1,"mode":"trusted-local"}"#).unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let upstream = Python::start(&root, port);
    let asked = Arc::new(Asked::default());
    let relay = counted(upstream.address, asked.clone()).await;
    let reader = front::brain::open::<front::brain::Opener>(&root).unwrap();

    // This integration-test binary contains one test, so its launch setting cannot race another.
    unsafe {
        std::env::set_var("MENTIS_RUST_WRITES", "leases,session_grant");
    }
    let running = front::start_with(
        Config {
            brain: root.clone(),
            workspace: root.clone(),
            host: "127.0.0.1".into(),
            port,
            upstream: relay,
            dist,
            route_table: None,
            secret: SECRET.into(),
            drain_limit: Duration::from_secs(2),
            mars: Vec::new(),
            lanes: None,
            public_origin: None,
        },
        reader.clone(),
    )
    .await
    .unwrap();
    let front_at = running.address;
    let serving = tokio::spawn(running.serve());
    let worker = || asked.worker.load(Ordering::SeqCst);
    let session_route = || asked.session.load(Ordering::SeqCst);

    let start = async |host: &str| {
        let (status, got) = post(
            front_at,
            "/api/worker/session",
            None,
            "",
            json!({"runtime": "claude", "host": host}),
        )
        .await;
        assert_eq!(status, 200, "{got}");
        got
    };
    // A host's first session creates its Participant, which is Python's to do: that one is
    // Python's grant, and so is its end.
    for host in ["host-a", "host-b"] {
        let first = start(host).await;
        let (status, ended) = post(
            front_at,
            "/api/worker/session/end",
            None,
            "",
            json!({"grant": first["grant"]}),
        )
        .await;
        assert_eq!(status, 200, "{ended}");
        assert_eq!(ended["ended"], first["execution"], "{ended}");
    }
    assert_eq!(session_route(), 4, "Python issued and ended the first sessions");
    let a = start("host-a").await;
    let b = start("host-b").await;
    assert_eq!(session_route(), 4, "both issued by the front");
    let (a_grant, b_grant) = (a["grant"].as_str().unwrap(), b["grant"].as_str().unwrap());
    let a_execution = a["execution"].as_str().unwrap();
    let op = async |grant: &str, op: &str, args: Value| {
        post(front_at, "/api/worker", Some(grant), "", json!({"op": op, "args": args})).await
    };

    // ANSWERED BY THE FRONT AT ONCE: there is no copy of Python's table to wait for.
    let port_of = |key: &str| json!({"kind": "port", "name": 9311, "op_key": key, "purpose": "t"});
    let (status, claimed) = op(a_grant, "claim_resource", port_of("a-1")).await;
    assert_eq!(status, 200, "{claimed}");
    let (status, refused) = op(b_grant, "claim_resource", port_of("b-1")).await;
    assert_eq!(status, 403, "{refused}");
    assert_eq!(refused["refusal"]["boundary"], "resource", "{refused}");
    assert_eq!(worker(), 0, "the leases of the front's sessions are judged by the front");

    // A CALL PYTHON STILL ANSWERS is answered under the grant the front hands it for that call.
    // `sources` is native but for argument values it leaves to Python: a count spelled in more
    // than 38 digits is one. (If that seam closes, pick another call the front forwards.)
    let forwarded = || json!({"limit": format!("{:0>40}", 5)});
    let (status, listed) = op(a_grant, "sources", forwarded()).await;
    assert_eq!(status, 200, "{listed}");
    assert_eq!(worker(), 1, "forwarded");
    // A caller's own hand-over of a session grant is taken out: Python sees no grant.
    let forged = format!(
        "X-Mentis-Native-Grant: {}\r\nX-Mentis-Sessions-Held: true\r\n",
        json!({"key": "0".repeat(64), "grant": {}})
    );
    let (status, refused) = post(
        front_at,
        "/api/worker",
        Some("a-token-nobody-issued"),
        &forged,
        json!({"op": "sources", "args": forwarded()}),
    )
    .await;
    assert_eq!(status, 403, "{refused}");

    // PYTHON NEVER ISSUES A SECOND GRANT for a session the front holds: a renewal asked by name
    // is Python's route, told which sessions the front holds.
    let (status, again) = post(
        front_at,
        "/api/worker/session",
        None,
        "",
        json!({"runtime": "claude", "host": "host-a", "participant": a["participant"],
               "continues": a_execution}),
    )
    .await;
    assert_eq!(status, 403, "{again}");
    assert!(again["error"].as_str().unwrap().contains("no live grant"), "{again}");
    assert_eq!(session_route(), 5, "the renewal by name was Python's");

    // THE END is the front's: recorded with its lease's release, then nothing is admitted.
    let before = session_route();
    let (status, ended) = post(
        front_at,
        "/api/worker/session/end",
        None,
        "",
        json!({"grant": a_grant}),
    )
    .await;
    assert_eq!(status, 200, "{ended}");
    assert_eq!(ended, json!({"ok": true, "ended": a_execution}));
    assert_eq!(session_route(), before, "ended by the front");
    let (status, refused) = op(a_grant, "resources", json!({})).await;
    assert_eq!(status, 403, "{refused}");
    assert!(
        refused["error"].as_str().unwrap().contains("live worker grant"),
        "{refused}"
    );
    let (status, listed) = op(b_grant, "resources", json!({})).await;
    assert_eq!(status, 200, "{listed}");
    assert_eq!(listed["leases"], json!([]), "the ended session's lease was released");
    let (status, now_b) = op(b_grant, "claim_resource", port_of("b-2")).await;
    assert_eq!(status, 200, "{now_b}");
    // Ending it again: the token is nobody's here, so Python says it ended nothing.
    let (status, twice) = post(
        front_at,
        "/api/worker/session/end",
        None,
        "",
        json!({"grant": a_grant}),
    )
    .await;
    assert_eq!(status, 200, "{twice}");
    assert_eq!(twice, json!({"ok": true, "ended": null}));
    // And a renewal of the ended session is refused by the record, as Python refuses it.
    let (status, renewed) = post(
        front_at,
        "/api/worker/session",
        None,
        "",
        json!({"runtime": "claude", "host": "host-a", "continues": a_execution}),
    )
    .await;
    assert_eq!(status, 403, "{renewed}");

    serving.abort();
    drop(reader);
    drop(upstream);
    let _ = std::fs::remove_dir_all(root);
    let _ = std::fs::remove_file(credential);
}

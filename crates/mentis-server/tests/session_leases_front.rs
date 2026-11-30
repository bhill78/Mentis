//! Hand-started sessions claim leases through a real front and a real Python server: the front
//! answers them itself, judging another session's lease by its own current copy of Python's grant
//! table, so Python is asked for no worker call once that copy holds both grants.

use std::io::{BufRead, BufReader};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use mentis_server::front::{self, Config};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const SECRET: &str = "session-leases-test-secret";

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

/// A relay to Python that counts the worker calls sent through it (a request line each, however
/// the connection is reused).
async fn counted(upstream: SocketAddr, asked: Arc<AtomicUsize>) -> SocketAddr {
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
                let line = b"POST /api/worker HTTP";
                let mut seen: Vec<u8> = Vec::new();
                let mut chunk = [0u8; 4096];
                loop {
                    let Ok(n) = client_read.read(&mut chunk).await else {
                        break;
                    };
                    if n == 0 {
                        break;
                    }
                    seen.extend_from_slice(&chunk[..n]);
                    let found = seen.windows(line.len()).filter(|w| w == line).count();
                    asked.fetch_add(found, Ordering::SeqCst);
                    // Keep only what a line split across reads could still need.
                    let keep = seen.len().min(line.len() - 1);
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
async fn post(front: SocketAddr, path: &str, grant: Option<&str>, body: Value) -> (u16, Value) {
    let body = body.to_string();
    let grant = grant.map_or(String::new(), |g| format!("X-Mentis-Worker: {g}\r\n"));
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: {front}\r\nX-Mentis-Client: 1\r\n{grant}\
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
async fn two_sessions_leases_are_answered_by_the_front_from_the_grants_it_mirrors() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("session-leases-front-{}", std::process::id()));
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
    // The front's port is chosen first: Python pushes its grants to it.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let upstream = Python::start(&root, port);
    let asked = Arc::new(AtomicUsize::new(0));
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

    let session = async |host: &str| {
        let (status, got) = post(
            front_at,
            "/api/worker/session",
            None,
            json!({"runtime": "claude", "host": host}),
        )
        .await;
        assert_eq!(status, 200, "{got}");
        (
            got["grant"].as_str().unwrap().to_owned(),
            got["execution"].as_str().unwrap().to_owned(),
        )
    };
    let (a, a_execution) = session("host-a").await;
    let (b, _) = session("host-b").await;
    let op = async |grant: &str, op: &str, args: Value| {
        post(front_at, "/api/worker", Some(grant), json!({"op": op, "args": args})).await
    };

    // Until the front's copy of the table holds a session's grant, its calls are Python's.
    let deadline = Instant::now() + Duration::from_secs(30);
    for grant in [&a, &b] {
        loop {
            let before = asked.load(Ordering::SeqCst);
            let (status, got) = op(grant, "resources", json!({})).await;
            assert_eq!(status, 200, "{got}");
            if asked.load(Ordering::SeqCst) == before {
                break;
            }
            assert!(Instant::now() < deadline, "the front never held the grant");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    let before = asked.load(Ordering::SeqCst);
    let port = |key: &str| json!({"kind": "port", "name": 9300, "op_key": key, "purpose": "tests"});
    let (status, claimed) = op(&a, "claim_resource", port("a-1")).await;
    assert_eq!(status, 200, "{claimed}");
    let (status, refused) = op(&b, "claim_resource", port("b-1")).await;
    assert_eq!(status, 403, "{refused}");
    assert_eq!(refused["refusal"]["boundary"], "resource", "{refused}");
    assert!(
        refused["error"]
            .as_str()
            .is_some_and(|e| e.contains(&a_execution[..8])),
        "{refused}"
    );
    let (status, listed) = op(&b, "resources", json!({})).await;
    assert_eq!(status, 200, "{listed}");
    assert_eq!(listed["leases"][0]["lease"], claimed["lease"], "{listed}");
    assert_eq!(listed["leases"][0]["yours"], false, "{listed}");
    let (status, released) = op(
        &a,
        "release_resource",
        json!({"kind": "port", "name": 9300, "op_key": "a-2"}),
    )
    .await;
    assert_eq!(status, 200, "{released}");
    assert_eq!(released["released"][0], claimed["lease"], "{released}");
    let (status, now_b) = op(&b, "claim_resource", port("b-2")).await;
    assert_eq!(status, 200, "{now_b}");
    assert_eq!(
        asked.load(Ordering::SeqCst),
        before,
        "Python was asked for no worker call"
    );

    serving.abort();
    drop(reader);
    drop(upstream);
    let _ = std::fs::remove_dir_all(root);
    let _ = std::fs::remove_file(credential);
}

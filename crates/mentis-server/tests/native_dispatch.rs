//! The launch-selected private hand-off reaches a real MARS process and durably completes a run.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mentis_record::{Flow, Param, ReadClass, RecordReader};
use mentis_server::front::{self, Config};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const SECRET: &str = "native-dispatch-test-secret";

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn python() -> PathBuf {
    std::env::var_os("MENTIS_PARITY_PYTHON")
        .map(PathBuf::from)
        .expect("MENTIS_PARITY_PYTHON names the oracle")
}

/// Python's private port, stood in: what it was asked about runs' ends, each answered `ok`.
fn private_port() -> (std::net::SocketAddr, Arc<Mutex<Vec<Value>>>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let held = asked.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let held = held.clone();
            std::thread::spawn(move || {
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let (mut got, mut chunk) = (Vec::new(), [0u8; 4096]);
                loop {
                    let Ok(n) = stream.read(&mut chunk) else {
                        return;
                    };
                    got.extend_from_slice(&chunk[..n]);
                    let text = String::from_utf8_lossy(&got).into_owned();
                    let Some((head, body)) = text.split_once("\r\n\r\n") else {
                        if n == 0 {
                            return;
                        }
                        continue;
                    };
                    let length: usize = head
                        .lines()
                        .find_map(|line| line.strip_prefix("Content-Length: "))
                        .and_then(|length| length.trim().parse().ok())
                        .unwrap_or(0);
                    if body.len() < length && n > 0 {
                        continue;
                    }
                    if head.starts_with("POST /private/learning ") {
                        assert!(head.contains(&format!("X-Mentis-Boot-Secret: {SECRET}")));
                        held.lock()
                            .unwrap()
                            .push(serde_json::from_str(body).unwrap());
                    }
                    let _ = stream.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
                          Content-Length: 12\r\nConnection: close\r\n\r\n{\"ok\": true}",
                    );
                    return;
                }
            });
        }
    });
    (address, asked)
}

fn started_act(reader: &dyn RecordReader, request: &str) -> Option<String> {
    let mut scope = reader.read_scope(ReadClass::Foreground).unwrap();
    let mut id = None;
    scope
        .query(
            "SELECT id FROM operational WHERE act = 'execution-started' AND caused_by = ?1",
            &[Param::Text(request)],
            &mut |row| {
                id = row.value(0)?.text().map(str::to_owned);
                Ok(Flow::Stop)
            },
        )
        .unwrap();
    id
}

fn seed_brain() -> (PathBuf, Value) {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("native-dispatch-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let made = Command::new(python())
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .arg(repo_root().join("crates/mentis-server/tests/support/native_managed_side.py"))
        .arg(&root)
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    (root, serde_json::from_slice(&made.stdout).unwrap())
}

fn completed(reader: &dyn RecordReader, request: &str) -> Option<String> {
    let mut scope = reader.read_scope(ReadClass::Foreground).ok()?;
    let mut answer = None;
    scope
        .query(
            "SELECT json_extract(r.detail, '$.collected_text') \
             FROM operational s JOIN operational r ON r.caused_by = s.id \
             WHERE s.act = 'execution-started' AND s.caused_by = ?1 \
               AND r.act = 'result-returned' ORDER BY r.seq DESC LIMIT 1",
            &[Param::Text(request)],
            &mut |row| {
                answer = row.value(0)?.text().map(str::to_owned);
                Ok(Flow::Stop)
            },
        )
        .ok()?;
    answer
}

fn act_count(reader: &dyn RecordReader, act: &str) -> i64 {
    let mut scope = reader.read_scope(ReadClass::Foreground).unwrap();
    let mut count = 0;
    scope
        .query(
            "SELECT COUNT(*) FROM operational WHERE act = ?1",
            &[Param::Text(act)],
            &mut |row| {
                count = row.value(0)?.integer().unwrap();
                Ok(Flow::Stop)
            },
        )
        .unwrap();
    count
}

async fn post(address: std::net::SocketAddr, path: &str, brain: &str, body: &str) -> Vec<u8> {
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream
        .write_all(
            format!(
                "POST {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Mentis-Client: 1\r\nX-Mentis-Brain: {brain}\r\nContent-Type: application/json\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.unwrap();
    response
}

async fn get(address: std::net::SocketAddr, path: &str) -> Vec<u8> {
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream
        .write_all(
            format!(
                "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Mentis-Client: 1\r\nConnection: close\r\n\r\n"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.unwrap();
    response
}

fn response_json(response: &[u8]) -> Value {
    let split = response
        .windows(4)
        .position(|bytes| bytes == b"\r\n\r\n")
        .unwrap();
    serde_json::from_slice(&response[split + 4..]).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn launch_selected_native_dispatch_drains_releases_and_completes_through_local_mars() {
    let (root, seeded) = seed_brain();
    let request = seeded["request"].as_str().unwrap().to_owned();
    let dist = root.join("dist");
    std::fs::create_dir_all(&dist).unwrap();
    std::fs::write(dist.join("index.html"), "<index>").unwrap();
    let credential = root.parent().unwrap().join(format!(
        "{}.owner-auth.json",
        root.file_name().unwrap().to_string_lossy()
    ));
    std::fs::write(&credential, r#"{"format":1,"mode":"trusted-local"}"#).unwrap();
    let reader = front::brain::open::<front::brain::Opener>(&root).unwrap();

    // This integration-test binary contains one test, so its launch setting cannot race another.
    unsafe { std::env::set_var("MENTIS_DISPATCH", "rust") };
    // The runtime asks for the run's own Mentis tools as codex and Claude do (mcpfix).
    unsafe { std::env::set_var("MENTIS_STAND_IN_ASK_MENTIS_TOOLS", "1") };
    let (upstream, learned) = private_port();
    let running = front::start_with(
        Config {
            brain: root.clone(),
            workspace: root.clone(),
            host: "127.0.0.1".into(),
            port: 0,
            upstream,
            dist,
            route_table: None,
            secret: SECRET.into(),
            drain_limit: Duration::from_secs(2),
            mars: vec![
                python().to_string_lossy().into_owned(),
                repo_root()
                    .join("tests/fakes/mars_native_dispatch_stand_in.py")
                    .to_string_lossy()
                    .into_owned(),
            ],
            lanes: None,
            public_origin: None,
        },
        reader.clone(),
    )
    .await
    .unwrap();
    let address = running.address;
    let serving = tokio::spawn(running.serve());

    let drained = post(
        address,
        "/api/server/drain",
        seeded["brain"].as_str().unwrap(),
        r#"{"on":true,"reason":"native route verification"}"#,
    )
    .await;
    assert!(String::from_utf8_lossy(&drained).starts_with("HTTP/1.1 200"));
    let drained = response_json(&drained);
    let drain = drained["drain"].as_str().unwrap().to_owned();
    assert_eq!(drained["draining"]["phase"], "draining");
    let working = get(address, "/api/working").await;
    assert!(String::from_utf8_lossy(&working).starts_with("HTTP/1.1 200"));
    assert_eq!(response_json(&working)["draining"]["phase"], "draining");

    let body = serde_json::json!({"expectation": request}).to_string();
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream
        .write_all(
            format!(
                "POST /private/dispatch HTTP/1.1\r\nHost: 127.0.0.1\r\n\
                 X-Mentis-Boot-Secret: {SECRET}\r\nContent-Type: application/json\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.unwrap();
    assert!(String::from_utf8_lossy(&response).starts_with("HTTP/1.1 202"));

    let held_deadline = Instant::now() + Duration::from_secs(10);
    while act_count(reader.as_ref(), "dispatch-held") == 0 {
        assert!(
            Instant::now() < held_deadline,
            "the native drain did not durably hold the start"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(completed(reader.as_ref(), &request).is_none());
    assert!(
        learned.lock().unwrap().is_empty(),
        "a held start's work has not ended: nothing is asked of it"
    );
    let cleared = post(
        address,
        "/api/server/drain",
        seeded["brain"].as_str().unwrap(),
        &serde_json::json!({"on": false, "drain": drain}).to_string(),
    )
    .await;
    assert!(String::from_utf8_lossy(&cleared).starts_with("HTTP/1.1 200"));
    let cleared = response_json(&cleared);
    assert_eq!(cleared["cleared"], true);
    assert_eq!(cleared["released"]["started"], 1);
    assert_eq!(act_count(reader.as_ref(), "dispatch-released"), 1);

    let deadline = Instant::now() + Duration::from_secs(15);
    let answer = loop {
        if let Some(answer) = completed(reader.as_ref(), &request) {
            break answer;
        }
        assert!(
            Instant::now() < deadline,
            "the native run did not durably complete"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    // THE RUN'S OWN MENTIS TOOLS ARE ANSWERED (mcpfix): the permission callback is handed the
    // runtime's own message, and codex's (`kind: execute`, named by `mars/tool`) and Claude's
    // calls are allowed by the run's grant, each recorded as a Mentis tool.
    assert!(
        answer.starts_with(
            "permission codex-call-1: selected:allow_once\n\
             permission claude-call-1: selected:allow_once\n\
             native stand-in answer\n\n```outcome"
        ),
        "{answer}"
    );
    let mut scope = reader.read_scope(ReadClass::Foreground).unwrap();
    let mut answered = Vec::new();
    scope
        .query(
            "SELECT detail FROM operational WHERE act = 'operation-answered' ORDER BY seq",
            &[],
            &mut |row| {
                answered.push(row.value(0)?.text().unwrap_or_default().to_owned());
                Ok(Flow::Continue)
            },
        )
        .unwrap();
    drop(scope);
    assert_eq!(answered.len(), 2, "{answered:?}");
    for (detail, tool) in answered.iter().zip(["resolve", "read_artifact"]) {
        let detail: Value = serde_json::from_str(detail).unwrap();
        assert_eq!(detail["answer"], "allowed", "{detail}");
        assert_eq!(detail["by"], "grant", "{detail}");
        assert_eq!(detail["operation"]["category"], "mentis", "{detail}");
        assert_eq!(
            detail["operation"]["summary"],
            format!("Use its Mentis tool {tool}")
        );
    }
    // The claim and its reconciliation are committed after the end act, each on its own.
    while act_count(reader.as_ref(), "expectation-met") == 0 {
        assert!(
            Instant::now() < deadline,
            "the run's claim was not reconciled"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(act_count(reader.as_ref(), "outcome-claimed"), 1);
    assert_eq!(act_count(reader.as_ref(), "expectation-met"), 1);

    // THE RUN'S END READS THE LEARNING QUESTION NATIVELY (`learning::after_run`): an ordinary
    // met end fires nothing, opens nothing, and Python is not asked.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(
        learned.lock().unwrap().is_empty(),
        "an ordinary end was asked of Python: {:?}",
        learned.lock().unwrap()
    );
    assert_eq!(act_count(reader.as_ref(), "learning-evaluation-opened"), 0);
    assert!(started_act(reader.as_ref(), &request).is_some());

    let refused = post(
        address,
        &format!("/api/work/{request}/stop"),
        "another-brain",
        r#"{"because":"must not land"}"#,
    )
    .await;
    assert!(String::from_utf8_lossy(&refused).starts_with("HTTP/1.1 409"));
    assert_eq!(act_count(reader.as_ref(), "work-parked"), 0);
    let stopped = post(
        address,
        &format!("/api/work/{request}/stop"),
        seeded["brain"].as_str().unwrap(),
        r#"{"because":"verification stop"}"#,
    )
    .await;
    assert!(String::from_utf8_lossy(&stopped).starts_with("HTTP/1.1 200"));
    assert_eq!(act_count(reader.as_ref(), "work-parked"), 1);

    serving.abort();
    drop(reader);
    let _ = std::fs::remove_dir_all(root);
    let _ = std::fs::remove_file(credential);
}

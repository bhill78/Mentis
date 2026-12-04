//! `/api/operations/void`, byte for byte and row for row against Python.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use mentis_record::write::{Writer, WriterConfig};
use mentis_record::{Brain, BrainOpener};
use mentis_server::front::{self, Config};
use mentis_server::operation_void::{self, Decision};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const T0: f64 = 1_900_001_000.5;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn python() -> Command {
    let exe =
        std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON names the oracle");
    let mut command = Command::new(exe);
    command
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8");
    command
}

fn ran(mut command: Command) -> String {
    let done = command.output().unwrap();
    assert!(
        done.status.success(),
        "Python: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    String::from_utf8(done.stdout).unwrap()
}

fn side(args: &[&str]) -> String {
    let mut command = python();
    command
        .arg(repo_root().join("crates/mentis-server/tests/support/operation_void_side.py"))
        .args(args);
    ran(command)
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn rows(root: &Path) -> BTreeMap<String, Vec<String>> {
    let mut command = python();
    command.arg("-c").arg(
        "import sqlite3,sys,json\nc=sqlite3.connect(sys.argv[1])\nout={}\n\
         def enc(x): return {'$bytes':x.hex()} if isinstance(x,bytes) else str(x)\n\
         for (t,) in c.execute(\"SELECT name FROM sqlite_master WHERE type='table'\"):\n\
         \x20 out[t]=sorted(json.dumps(list(r),default=enc) for r in c.execute(f'SELECT * FROM \"{t}\"'))\n\
         print(json.dumps(out))"
    ).arg(root.join("corpus.db"));
    serde_json::from_str(&ran(command)).unwrap()
}

async fn front(root: &Path) -> (SocketAddr, String) {
    std::fs::create_dir_all(root.join("dist")).unwrap();
    let credential = root.parent().unwrap().join(format!(
        "{}.owner-auth.json",
        root.file_name().unwrap().to_string_lossy()
    ));
    std::fs::write(
        credential,
        r#"{"format":1,"install":"native","mode":"trusted-local","sessions":[]}"#,
    )
    .unwrap();
    let reader = Brain::open(root).unwrap();
    let brain = front::brain::key(root, &reader).unwrap().unwrap();
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = Config {
        brain: root.to_path_buf(),
        workspace: root.to_path_buf(),
        host: "127.0.0.1".into(),
        port: 0,
        upstream: upstream.local_addr().unwrap(),
        dist: root.join("dist"),
        route_table: Some(repo_root().join("crates/mentis-server/route-table.no-python.json")),
        secret: "operation-void-test".into(),
        drain_limit: Duration::from_secs(2),
        mars: vec!["no-mars-here".into()],
        lanes: None,
        public_origin: None,
    };
    let running = front::start_with(config, Arc::new(reader)).await.unwrap();
    let address = running.address;
    tokio::spawn(running.serve());
    let (mirror, _) = tokio::time::timeout(Duration::from_secs(1), upstream.accept())
        .await
        .unwrap()
        .unwrap();
    drop(mirror);
    (address, brain)
}

async fn post_as(
    address: SocketAddr,
    body: &Value,
    brain: &str,
    content_type: &str,
) -> (u16, Value) {
    let mut stream = TcpStream::connect(address).await.unwrap();
    let body = body.to_string();
    let request = format!(
        "POST /api/operations/void HTTP/1.1\r\nHost: {address}\r\nX-Mentis-Client: 1\r\nX-Mentis-Brain: {brain}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    stream.shutdown().await.unwrap();
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).await.unwrap();
    let split = answer
        .windows(4)
        .position(|part| part == b"\r\n\r\n")
        .unwrap()
        + 4;
    let (head, body) = answer.split_at(split);
    let status = std::str::from_utf8(head)
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    (status, serde_json::from_slice(body).unwrap())
}

async fn post(address: SocketAddr, body: &Value, brain: &str) -> (u16, Value) {
    post_as(address, body, brain, "application/json").await
}

async fn get(address: SocketAddr, path: &str, brain: &str) -> (u16, Value) {
    let mut stream = TcpStream::connect(address).await.unwrap();
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: {address}\r\nX-Mentis-Client: 1\r\nX-Mentis-Brain: {brain}\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    stream.shutdown().await.unwrap();
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).await.unwrap();
    let split = answer
        .windows(4)
        .position(|part| part == b"\r\n\r\n")
        .unwrap()
        + 4;
    let (head, body) = answer.split_at(split);
    let status = std::str::from_utf8(head)
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    (status, serde_json::from_slice(body).unwrap())
}

#[test]
fn an_owner_can_finally_void_only_their_unanswered_decision_as_python_does() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("operation-void-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let base = dir.join("base");
    let mut create = python();
    create
        .arg("-c")
        .arg("import sys\nfrom mentis.api import create_corpus\ncreate_corpus(sys.argv[1]).close()")
        .arg(&base);
    ran(create);
    let ids: Value = serde_json::from_str(&side(&["seed", base.to_str().unwrap()])).unwrap();
    let owner = ids["owner"].as_str().unwrap();
    let other = ids["other"].as_str().unwrap();
    let bodies = vec![
        json!({"op":"decision:new"}),
        json!({"op":"decision:new","author":"ent-nobody"}),
        json!({"op":"decision:new","author":other}),
        json!({"op":"some-key","author":owner}),
        json!({"op":"decision:landed","author":owner}),
        json!({"op":"decision:new","author":owner}),
        json!({"op":"decision:new","author":owner}),
        json!({"op":format!("decision:{}", "x".repeat(201)),"author":owner}),
    ];
    let steps: Vec<Value> = bodies
        .into_iter()
        .enumerate()
        .map(|(n, body)| json!({"body":body,"at":T0+n as f64,"ids":[format!("opr-v01d{n:07}")]}))
        .collect();
    let theirs = dir.join("python");
    let ours = dir.join("rust");
    copy(&base, &theirs);
    copy(&base, &ours);
    let steps_file = dir.join("steps.json");
    std::fs::write(&steps_file, serde_json::to_vec(&steps).unwrap()).unwrap();
    let expected: Vec<Value> = serde_json::from_str(&side(&[
        "run",
        theirs.to_str().unwrap(),
        steps_file.to_str().unwrap(),
    ]))
    .unwrap();
    let (writer, task) = Writer::open(&ours, WriterConfig::default()).unwrap();
    for (step, expected) in steps.iter().zip(&expected) {
        let mut fresh = step["ids"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
            .into_iter();
        let got = operation_void::run(
            &writer,
            step["body"].clone(),
            ours.clone(),
            step["at"].as_f64().unwrap(),
            Box::new(move |_| fresh.next().unwrap()),
        )
        .unwrap();
        let Decision::Answered(body) = got else {
            panic!("not owned: {step}")
        };
        let got =
            json!({"status":200,"body":serde_json::from_str::<Value>(&body.dumps()).unwrap()});
        assert_eq!(&got, expected, "{step}");
    }
    drop(writer);
    task.join();
    assert_eq!(rows(&theirs), rows(&ours));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fresh_no_python_brain_can_void_an_unanswered_quiet_decision_submission() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("operation-void-front-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let root = dir.join("brain");
    Brain::create(&root).unwrap();
    let (owner, _) = mentis_install::initialize_new_brain(&root).unwrap();
    let body = json!({"op":"decision:quiet-unsent:1","author":owner});
    let (address, brain) = front(&root).await;
    let (status, refusal) = post_as(address, &body, &brain, "text/plain").await;
    assert_eq!(status, 415, "{refusal}");
    assert_eq!(
        refusal,
        json!({
            "error":"a JSON route takes Content-Type: application/json",
            "kind":"PermissionError"
        })
    );
    let (status, first) = post(address, &body, &brain).await;
    assert_eq!(status, 200, "{first}");
    assert_eq!(first["recorded"], false);
    assert_eq!(first["voided"], true);
    let path = format!("/api/operations?op=decision%3Aquiet-unsent%3A1&author={owner}");
    let (status, read) = get(address, &path, &brain).await;
    assert_eq!(status, 200, "{read}");
    assert_eq!(
        read,
        json!({
            "op":"decision:quiet-unsent:1",
            "author":owner,
            "recorded":false,
            "voided":true
        })
    );
    let (status, replay) = post(address, &body, &brain).await;
    assert_eq!(status, 200, "{replay}");
    assert_eq!(replay, first);
}

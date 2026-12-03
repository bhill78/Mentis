//! Owner timer marks, byte for byte and row for row against Python.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use mentis_ops::window::Window;
use mentis_record::write::{Writer, WriterConfig};
use mentis_record::{Brain, BrainOpener};
use mentis_server::front::{self, Config};
use mentis_server::timer_writes::{self, Decision};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const T0: f64 = 1_900_003_000.5;
const TIMER: &str =
    "Track this.\n\n```timer version=1 name=focus title=\"Focus\" box=25m break=5m\n```";

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}
fn fixtures() -> PathBuf {
    PathBuf::from(std::env::var_os("MENTIS_R1_FIXTURES").expect("fixtures"))
}
fn python() -> Command {
    let mut command = Command::new(std::env::var_os("MENTIS_PARITY_PYTHON").expect("oracle"));
    command
        .current_dir(root())
        .env("PYTHONPATH", root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .env(
            "MENTIS_FLUID_DIST",
            fixtures().join("py-b8e324c/apps/fluid-web/dist"),
        );
    command
}
fn ran(mut command: Command) -> String {
    let done = command.output().unwrap();
    assert!(
        done.status.success(),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
    String::from_utf8(done.stdout).unwrap()
}
fn side(args: &[&str]) -> String {
    let mut command = python();
    command
        .arg(root().join("crates/mentis-server/tests/support/timer_writes_side.py"))
        .args(args);
    ran(command)
}
fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy(&entry.path(), &target)
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}
fn rows(brain: &Path) -> BTreeMap<String, Vec<String>> {
    let mut command = python();
    command.arg("-c").arg("import sqlite3,sys,json\nc=sqlite3.connect(sys.argv[1])\nout={}\ndef enc(x): return {'$bytes':x.hex()} if isinstance(x,bytes) else str(x)\nfor (t,) in c.execute(\"SELECT name FROM sqlite_master WHERE type='table'\"):\n out[t]=sorted(json.dumps(list(r),default=enc) for r in c.execute(f'SELECT * FROM \"{t}\"'))\nprint(json.dumps(out))").arg(brain.join("corpus.db"));
    serde_json::from_str(&ran(command)).unwrap()
}
fn ids(n: usize) -> Vec<Value> {
    (0..16)
        .map(|i| Value::String(format!("ent-tmr{n:03}{i:05}")))
        .collect()
}

async fn front(brain_root: &Path) -> (SocketAddr, String) {
    let credential = brain_root.parent().unwrap().join(format!(
        "{}.owner-auth.json",
        brain_root.file_name().unwrap().to_string_lossy()
    ));
    std::fs::write(
        credential,
        r#"{"format":1,"install":"native","mode":"trusted-local","sessions":[]}"#,
    )
    .unwrap();
    let reader = Brain::open(brain_root).unwrap();
    let brain = front::brain::key(brain_root, &reader).unwrap().unwrap();
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = Config {
        brain: brain_root.to_path_buf(),
        workspace: brain_root.to_path_buf(),
        host: "127.0.0.1".into(),
        port: 0,
        upstream: upstream.local_addr().unwrap(),
        dist: fixtures().join("py-b8e324c/apps/fluid-web/dist"),
        route_table: Some(root().join("crates/mentis-server/route-table.no-python.json")),
        secret: "timer-writes-test".into(),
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

async fn post(address: SocketAddr, path: &str, body: &Value, brain: &str) -> (u16, Value) {
    let mut stream = TcpStream::connect(address).await.unwrap();
    let body = body.to_string();
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: {address}\r\nX-Mentis-Client: 1\r\nX-Mentis-Brain: {brain}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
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
fn owner_timer_marks_match_python() {
    let dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("timer-writes-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let base = dir.join("base");
    let mut create = python();
    create
        .arg("-c")
        .arg("import sys\nfrom mentis.api import create_corpus\ncreate_corpus(sys.argv[1]).close()")
        .arg(&base);
    ran(create);
    let seed: Value = serde_json::from_str(&side(&["seed", base.to_str().unwrap()])).unwrap();
    let post = seed["post"].as_str().unwrap();
    let version = seed["version"].as_str().unwrap();
    let bodies = vec![
        json!({"action":"start","op":"start"}),
        json!({"action":"start","op":"start"}),
        json!({"action":"start","op":"start-again"}),
        json!({"action":"stop","reason":"done","op":"stop"}),
        json!({"action":"stop","reason":"done","op":"stop"}),
        json!({"action":"continue","op":"continue-stopped"}),
        json!({"action":"wrong","op":"wrong"}),
        json!({"action":"start","at":"2030-01-01T00:00:00Z","op":"start-at"}),
        json!({"action":"start","replaces":{},"op":"start-replacing-nothing"}),
        json!({"action":"stop","replaces":0,"reason":"done","op":"stop-replacing-nothing"}),
        json!({"action":"stop","op":"stop-when-stopped"}),
        json!({"action":"stop","run":"ent-nothing","op":"stop-no-run"}),
        json!({"action":"stop","replaces":"ent-nothing","at":"2030-03-18T00:00:00Z","op":"stop-wrong-replaces"}),
        json!({"action":"start","run":"ent-nothing","op":"start-naming-a-run"}),
        json!({"action":"continue","run":"ent-nothing","op":"continue-another"}),
        json!({"action":"start","replaces":["ent-nothing"],"op":"start-replacing"}),
        json!({"action":"start","op":"start-to-end"}),
        json!({"action":"stop","at":"2001-01-01T00:00:00Z","op":"stop-too-early"}),
        json!({"action":"start","part":4,"op":"start-no-part"}),
        json!({"action":"stop","midnight":"not a time","op":"stop-unread-state"}),
        json!({"action":"stop","midnight":"not a time","op":"stop-unread-state"}),
    ];
    let steps: Vec<Value> = bodies
        .into_iter()
        .enumerate()
        .map(|(n, body)| {
            let asked = if n == 1 { version } else { post };
            json!({"post":asked,"block":"focus","body":body,"at":T0+n as f64,"ids":ids(n)})
        })
        .collect();
    let theirs = dir.join("python");
    let ours = dir.join("rust");
    copy(&base, &theirs);
    copy(&base, &ours);
    let file = dir.join("steps.json");
    std::fs::write(&file, serde_json::to_vec(&steps).unwrap()).unwrap();
    let expected: Vec<Value> = serde_json::from_str(&side(&[
        "run",
        theirs.to_str().unwrap(),
        file.to_str().unwrap(),
    ]))
    .unwrap();
    let window = Arc::new(Window::new(
        &ours,
        &fixtures().join("py-b8e324c/apps/fluid-web/dist"),
    ));
    let bundle = Arc::new(window.bundle().unwrap());
    let (writer, task) = Writer::open(&ours, WriterConfig::default()).unwrap();
    for (step, want) in steps.iter().zip(&expected) {
        let mut fresh = step["ids"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
            .into_iter();
        let got = timer_writes::run(
            &writer,
            step["post"].as_str().unwrap().to_owned(),
            step["block"].as_str().unwrap().to_owned(),
            step["body"].clone(),
            ours.clone(),
            step["at"].as_f64().unwrap(),
            Box::new(move |_| fresh.next().unwrap()),
            window.clone(),
            bundle.clone(),
        )
        .unwrap();
        let Decision::Answered(answer) = got else {
            panic!("not owned: {step}")
        };
        let got = json!({"status":answer.status,"answer":serde_json::from_str::<Value>(&answer.body.dumps()).unwrap()});
        assert_eq!(&got, want, "{step}");
    }
    drop(writer);
    task.join();
    let (expected_rows, got_rows) = (rows(&theirs), rows(&ours));
    for (table, expected) in expected_rows {
        let got = &got_rows[&table];
        if expected != *got {
            let first = expected
                .iter()
                .zip(got)
                .position(|(a, b)| a != b)
                .unwrap_or(expected.len().min(got.len()));
            panic!(
                "table {table}, row {first}:\npython={}\nrust={}\nlengths {} != {}",
                expected.get(first).map_or("<none>", String::as_str),
                got.get(first).map_or("<none>", String::as_str),
                expected.len(),
                got.len()
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fresh_no_python_brain_can_mark_its_owners_timer() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("timer-writes-front-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let brain_root = dir.join("brain");
    Brain::create(&brain_root).unwrap();
    let (owner, conversation) = mentis_install::initialize_new_brain(&brain_root).unwrap();
    let (address, brain) = front(&brain_root).await;
    let (status, posted) = post(
        address,
        "/fluid/api/posts",
        &json!({"conversation":conversation,"author":owner,"text":TIMER,
                "parts":[{"type":"text","text":TIMER}],"addressed_to":[],"topics":[],
                "because":null,"action":"record-only","op":"quiet-timer-post"}),
        &brain,
    )
    .await;
    assert_eq!(status, 200, "{posted}");
    let timer_post = posted["post"].as_str().unwrap();
    let path = format!("/api/timers/{timer_post}/focus/marks");
    let (status, started) = post(
        address,
        &path,
        &json!({"action":"start","op":"quiet-timer-start"}),
        &brain,
    )
    .await;
    assert_eq!(status, 200, "{started}");
    assert_eq!(started["action"], "start");
    assert_eq!(started["holder"], owner);
    assert_eq!(started["state"]["state"], "running");
    let state_path = format!("/api/timers/{timer_post}/focus");
    let (status, state) = get(address, &state_path, &brain).await;
    assert_eq!(status, 200, "{state}");
    assert_eq!(state["holder"], owner);
    assert_eq!(state["state"], "running");
    assert_eq!(state["you"], owner);
    let about_path = format!("/api/timers/about/{timer_post}");
    let (status, spent) = get(address, &about_path, &brain).await;
    assert_eq!(status, 200, "{spent}");
    assert_eq!(spent["about"]["ref"], timer_post);
    assert_eq!(spent["holder"], owner);
    assert_eq!(spent["you"], owner);
}

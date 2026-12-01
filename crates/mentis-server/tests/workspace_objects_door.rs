//! `workspace_objects` through a real front, with no Python behind it: a natively dispatched run
//! is answered as Python's door answered it, behind the `artifacts` family; what the door does not
//! answer has nowhere to go and is not answered here.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use mentis_server::front::grants::{Grant, Identity};
use mentis_server::front::{self, Config};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

/// `workspace_objects_side.py world`: routed work, and what Python's door answered each call.
fn world(root: &Path) -> Vec<Value> {
    let executable =
        std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON names the oracle");
    let done = Command::new(executable)
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .arg(repo_root().join("crates/mentis-server/tests/support/workspace_objects_side.py"))
        .arg("world")
        .arg(root)
        .output()
        .unwrap();
    assert!(
        done.status.success(),
        "Python: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    serde_json::from_slice(&done.stdout).unwrap()
}

/// One worker call: its status and body.
async fn ask(
    front: std::net::SocketAddr,
    brain: &Path,
    token: &str,
    args: &Value,
) -> (u16, String) {
    let body = json!({"corpus": brain.to_str().unwrap(), "op": "workspace_objects", "args": args})
        .to_string();
    let request = format!(
        "POST /api/worker HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Type: application/json\r\n\
         X-Mentis-Worker: {token}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        front.port(),
        body.len()
    );
    let mut stream = TcpStream::connect(front).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(60), stream.read_to_end(&mut answer)).await;
    let answer = String::from_utf8_lossy(&answer).into_owned();
    let status = answer
        .split(' ')
        .nth(1)
        .and_then(|status| status.parse().ok())
        .unwrap_or_else(|| panic!("no answer: {answer}"));
    let body = answer.split_once("\r\n\r\n").map_or("", |(_, body)| body);
    (status, body.to_owned())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_native_run_reads_its_routed_workspace_with_python_gone() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("workspace-objects-door-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let brain = root.join("brain");
    let calls = world(&brain);
    let dist = root.join("dist");
    std::fs::create_dir_all(&dist).unwrap();
    std::fs::write(dist.join("index.html"), "<index>").unwrap();
    let credential = root.join("brain.owner-auth.json");
    std::fs::write(&credential, r#"{"format":1,"mode":"trusted-local"}"#).unwrap();
    let reader = front::brain::open::<front::brain::Opener>(&brain).unwrap();

    // This integration-test binary contains one test, so its launch setting cannot race another.
    unsafe { std::env::set_var("MENTIS_RUST_WRITES", "artifacts") };
    // A port nothing listens on: whatever the front forwards is not answered.
    let nobody = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let running = front::start_with(
        Config {
            brain: brain.clone(),
            workspace: brain.clone(),
            host: "127.0.0.1".into(),
            port: 0,
            upstream: nobody,
            dist,
            route_table: None,
            secret: "workspace-objects-door-secret".into(),
            drain_limit: Duration::from_secs(2),
            mars: vec!["no-mars-here".into()],
            lanes: None,
            public_origin: None,
        },
        reader.clone(),
    )
    .await
    .unwrap();
    let front = running.address;
    let grants = running.native_grants();
    let serving = tokio::spawn(running.serve());

    let grant = |call: &Value, scope: &str, execution: &str| {
        let text = |name: &str| call["grant"][name].as_str().map(str::to_owned);
        let prepared = grants
            .prepare(Grant {
                corpus: call["brain"].as_str().unwrap().to_owned(),
                scope: scope.into(),
                operations: Some(Vec::new()),
                identity: Some(Identity {
                    instance: Some(execution.into()),
                    participant: text("participant"),
                    runtime: text("runtime"),
                    expectation: text("expectation"),
                    conversation: text("conversation"),
                    run: None,
                    persona: None,
                    host: None,
                }),
                delivered: Some(Vec::new()),
            })
            .unwrap();
        prepared.activate().unwrap();
        prepared
    };

    let mut answered = 0;
    for (n, call) in calls.iter().enumerate() {
        let label = call["label"].as_str().unwrap();
        let run = grant(call, "worker", &format!("exe-{n}"));
        let got = ask(front, &brain, run.token(), &call["args"]).await;
        let expected = (
            call["status"].as_u64().unwrap() as u16,
            call["body"].as_str().unwrap().to_owned(),
        );
        assert_eq!(got, expected, "{label}");
        answered += 1;
    }
    assert!(answered >= 25, "{answered}");

    // A scope this door doesn't answer: nothing is said of the workspace.
    let session = grant(&calls[0], "manual-session", "exe-session");
    let (status, body) = ask(front, &brain, session.token(), &calls[0]["args"]).await;
    assert_ne!(status, 200, "{body}");
    assert!(!body.contains("mag-one"), "{body}");

    serving.abort();
    drop(reader);
    let _ = std::fs::remove_dir_all(root);
}

//! The governed TEST deploy through the real worker door. The release tool is a fixture: this
//! test never touches TEST or DAY-TO-DAY and never runs the real release tool.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use mentis_server::front::grants::{Grant, Identity};
use mentis_server::front::{self, Config};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

async fn call(front: std::net::SocketAddr, token: &str, args: Value) -> (u16, Value) {
    let body = json!({"op": "initiate_release", "args": args}).to_string();
    let request = format!(
        "POST /api/worker HTTP/1.1\r\nHost: {front}\r\nContent-Type: application/json\r\n\
         X-Mentis-Worker: {token}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let mut stream = TcpStream::connect(front).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), stream.read_to_end(&mut answer))
        .await
        .expect("the real door answers")
        .unwrap();
    let answer = String::from_utf8(answer).unwrap();
    let status = answer.split(' ').nth(1).unwrap().parse().unwrap();
    let body = answer.split_once("\r\n\r\n").unwrap().1;
    (status, serde_json::from_str(body).unwrap())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn governed_release_is_test_only_refuses_in_words_and_detaches_through_the_real_door() {
    let scratch = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("governed-release-front-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    let brain = scratch.join("brain");
    mentis_record::Brain::create(&brain).unwrap();
    mentis_install::initialize_new_brain(&brain).unwrap();
    let dist = scratch.join("dist");
    std::fs::create_dir_all(&dist).unwrap();
    std::fs::write(dist.join("index.html"), "<index>").unwrap();
    std::fs::write(
        scratch.join("brain.owner-auth.json"),
        r#"{"format":1,"mode":"trusted-local"}"#,
    )
    .unwrap();
    let invocations = scratch.join("release-invocations.jsonl");
    let marker = scratch.join("detached-finished.txt");
    let oracle = std::env::var("MENTIS_PARITY_PYTHON").expect("the fixture Python");
    let stub = repo_root().join("crates/mentis-server/tests/support/release_tool_stub.py");
    unsafe {
        std::env::set_var("MENTIS_RUST_WRITES", "");
        std::env::set_var("MENTIS_RELEASE_PYTHON", oracle);
        std::env::set_var("MENTIS_RELEASE_TOOL", stub);
        std::env::set_var("MENTIS_RELEASE_STUB_LOG", &invocations);
        std::env::set_var("MENTIS_RELEASE_STUB_MARKER", &marker);
    }

    // Anything forwarded reaches this listener. A governed op must never need Python.
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_at = upstream.local_addr().unwrap();
    let reader = front::brain::open::<front::brain::Opener>(&brain).unwrap();
    let running = front::start_with(
        Config {
            brain: brain.clone(),
            workspace: scratch.clone(),
            host: "127.0.0.1".into(),
            port: 0,
            upstream: upstream_at,
            dist,
            route_table: None,
            secret: "governed-release-front".into(),
            drain_limit: Duration::from_secs(2),
            mars: vec!["no-mars-here".into()],
            lanes: None,
            public_origin: None,
        },
        reader.clone(),
    )
    .await
    .unwrap();
    let front_at = running.address;
    let grants = running.native_grants();
    let serving = tokio::spawn(running.serve());

    let grant = |operations: Vec<String>, execution: &str| {
        let prepared = grants
            .prepare(Grant {
                corpus: brain.to_string_lossy().into_owned(),
                scope: "organising".into(),
                operations: Some(operations),
                identity: Some(Identity {
                    instance: Some(execution.into()),
                    participant: None,
                    runtime: Some("release-test".into()),
                    expectation: None,
                    conversation: None,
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
    let denied = grant(vec!["respond".into()], "exe-denied");
    let allowed = grant(vec!["initiate_release".into()], "exe-allowed");

    let (status, body) = call(
        front_at,
        denied.token(),
        json!({"release":"ready", "environment":"test"}),
    )
    .await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(body["refusal"]["boundary"], "scope", "{body}");
    assert_eq!(body["refusal"]["op"], "initiate_release", "{body}");

    for environment in ["production", "DAY-TO-DAY", "staging"] {
        let (status, body) = call(
            front_at,
            allowed.token(),
            json!({"release":"ready", "environment":environment}),
        )
        .await;
        assert_eq!(status, 403, "{environment}: {body}");
        assert!(
            body.to_string().contains("mechanical TEST"),
            "{environment}: {body}"
        );
    }
    let (status, body) = call(
        front_at,
        allowed.token(),
        json!({
            "release":"ready", "environment":"test",
            "qualification_override":"agent-supplied words"
        }),
    )
    .await;
    assert_eq!(status, 400, "{body}");
    assert!(
        body.to_string()
            .contains("not an initiate_release argument"),
        "{body}"
    );

    let (status, body) = call(
        front_at,
        allowed.token(),
        json!({"release":"missing-gate", "environment":"test"}),
    )
    .await;
    assert_eq!(status, 409, "{body}");
    let words = body["error"].as_str().unwrap();
    assert!(
        words.contains("no tests recorded for tree abcdef123456"),
        "{words}"
    );
    assert!(
        words.contains("mentis_env.py record missing-gate tests --result pass --by WHO --evidence <gate log naming the tree>"),
        "{words}"
    );

    let (status, body) = call(
        front_at,
        allowed.token(),
        json!({"release":"ready", "environment":"test", "wait_for_runs_s":37}),
    )
    .await;
    assert_eq!(status, 202, "{body}");
    assert_eq!(body["environment"], "test");
    assert!(body["pid"].as_u64().is_some(), "{body}");

    // Ending the front's serving task stands in for the asking run going away. The release child
    // belongs to the persistent front, not the run's process containment, and keeps running.
    serving.abort();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !marker.is_file() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        std::fs::read_to_string(&marker).unwrap().trim(),
        "detached release tool survived"
    );
    let calls = std::fs::read_to_string(&invocations).unwrap();
    assert!(calls.contains("--check-only"), "{calls}");
    assert!(
        calls.contains("--wait-for-runs") && calls.contains("37"),
        "{calls}"
    );

    // No governed call was forwarded to the Python compatibility server. The mirror may have
    // made its own private grant-pull connection, so inspect everything the stand-in received.
    let mut upstream_requests = Vec::new();
    while let Ok(Ok((mut connection, _))) =
        tokio::time::timeout(Duration::from_millis(100), upstream.accept()).await
    {
        let mut bytes = vec![0; 4096];
        if let Ok(Ok(got)) =
            tokio::time::timeout(Duration::from_millis(100), connection.read(&mut bytes)).await
        {
            upstream_requests.push(String::from_utf8_lossy(&bytes[..got]).into_owned());
        }
    }
    assert!(
        upstream_requests
            .iter()
            .all(|request| !request.starts_with("POST /api/worker ")),
        "{upstream_requests:#?}"
    );
    drop(reader);
    let _ = std::fs::remove_dir_all(scratch);
}

//! The Python-free front owns the exact ordinary Record-only post transaction.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use mentis_record::{Brain, BrainOpener};
use mentis_server::front::{self, Config};
use serde_json::Value as Json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("record-only-post-{}", std::process::id()))
}

fn python() -> std::process::Command {
    let mut command = std::process::Command::new(
        std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON"),
    );
    let fixtures =
        PathBuf::from(std::env::var_os("MENTIS_R1_FIXTURES").expect("MENTIS_R1_FIXTURES"));
    command
        .current_dir(repo())
        .env("PYTHONPATH", repo())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env(
            "MENTIS_FLUID_DIST",
            fixtures.join("py-b8e324c/apps/fluid-web/dist"),
        );
    command
}

fn seed(root: &Path) -> Json {
    let _ = std::fs::remove_dir_all(root);
    let made = python()
        .arg("-c")
        .arg("import sys; from mentis.api import create_corpus; create_corpus(sys.argv[1]).close()")
        .arg(root)
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    let made = python()
        .arg(repo().join("crates/mentis-server/tests/support/turns_side.py"))
        .args(["seed", root.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    serde_json::from_slice(&made.stdout).unwrap()
}

fn grow_unrelated(root: &Path, count: usize) -> Json {
    let made = python()
        .arg(repo().join("crates/mentis-server/tests/support/object_reads_side.py"))
        .arg("grow-unrelated")
        .arg(root)
        .arg(count.to_string())
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    serde_json::from_slice(&made.stdout).unwrap()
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
        route_table: Some(repo().join("crates/mentis-server/route-table.no-python.json")),
        secret: "record-only-test".into(),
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

async fn ask(
    address: SocketAddr,
    method: &str,
    path: &str,
    body: Option<&Json>,
    brain: &str,
) -> (u16, Json) {
    let mut stream = TcpStream::connect(address).await.unwrap();
    let body = body.map(Json::to_string).unwrap_or_default();
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {address}\r\nX-Mentis-Client: 1\r\nX-Mentis-Brain: {brain}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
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

async fn timed_posts(address: SocketAddr, brain: &str, ids: &Json, phase: &str) -> Duration {
    let mut best = Duration::MAX;
    for attempt in 0..5 {
        let body = serde_json::json!({
            "conversation": ids["c1"], "author": ids["owner"],
            "text": format!("{phase} history cost {attempt}"), "action": "record-only",
            "op": format!("record-only-cost-{phase}-{attempt}")
        });
        let started = Instant::now();
        let (status, answer) = ask(address, "POST", "/fluid/api/posts", Some(&body), brain).await;
        best = best.min(started.elapsed());
        assert_eq!(status, 200, "{answer}");
    }
    best
}

#[tokio::test(flavor = "multi_thread")]
async fn plain_record_only_post_reply_and_replay_need_no_python() {
    let root = root();
    let ids = seed(&root);
    let (address, brain) = front(&root).await;
    let body = serde_json::json!({
        "conversation": ids["c1"], "author": ids["owner"], "text": "Recorded by Rust.",
        "action": "record-only", "op": "rust-record-only-1"
    });
    let (status, first) = ask(address, "POST", "/fluid/api/posts", Some(&body), &brain).await;
    assert_eq!(status, 200, "{first}");
    assert_eq!(first["home"], ids["c1"]);
    assert_eq!(first["action"], "record-only");
    assert_eq!(first["dispatched"], 0);
    assert_eq!(first["operation"]["nothing_is_owed"], true);
    let post = first["post"].as_str().unwrap();

    let (status, read) = ask(
        address,
        "GET",
        &format!("/fluid/api/posts?ids={post}"),
        None,
        &brain,
    )
    .await;
    assert_eq!(status, 200, "{read}");
    assert_eq!(read["posts"][0]["home"], ids["c1"]);
    assert_eq!(read["posts"][0]["parts"][0]["text"], "Recorded by Rust.");

    let (status, replay) = ask(address, "POST", "/fluid/api/posts", Some(&body), &brain).await;
    assert_eq!(status, 200, "{replay}");
    assert_eq!(replay["post"], post);
    assert_eq!(replay["replayed"], true);

    let reply = serde_json::json!({
        "conversation": ids["c1"], "author": ids["coach"], "text": "A Rust reply.",
        "action": "record-only", "replies_to": post, "op": "rust-record-only-2"
    });
    let (status, reply) = ask(address, "POST", "/fluid/api/posts", Some(&reply), &brain).await;
    assert_eq!(status, 200, "{reply}");
    let (status, read) = ask(
        address,
        "GET",
        &format!("/fluid/api/posts?ids={}", reply["post"].as_str().unwrap()),
        None,
        &brain,
    )
    .await;
    assert_eq!(status, 200, "{read}");
    assert_eq!(read["posts"][0]["reply_to"], post);

    // A renamed Conversation answers with the name it has now.
    let renamed = serde_json::json!({
        "conversation": ids["c3"], "author": ids["owner"], "text": "In the renamed one.",
        "action": "record-only", "op": "rust-record-only-3"
    });
    let (status, renamed) = ask(address, "POST", "/fluid/api/posts", Some(&renamed), &brain).await;
    assert_eq!(status, 200, "{renamed}");
    assert_eq!(renamed["home_name"], "New name");

    // The composer's own record-only body: references, Topics and addressees, no Python either.
    let composed = serde_json::json!({
        "conversation": ids["c1"], "author": ids["owner"], "text": "As composed.",
        "parts": [{"type": "text", "text": "As "},
                  {"type": "turn", "ref": post, "text": "composed."}],
        "addressed_to": [ids["coach"]], "topics": [], "because": null, "dispatch": [],
        "action": "record-only", "op": "rust-record-only-composed"
    });
    let (status, composed) = ask(address, "POST", "/fluid/api/posts", Some(&composed), &brain).await;
    assert_eq!(status, 200, "{composed}");
    assert_eq!(composed["operation"]["nothing_is_owed"], true);
    assert_eq!(composed["dispatched"], 0);

    let richer = serde_json::json!({
        "conversation": ids["c1"], "author": ids["owner"], "text": "work",
        "action": "ask-mentis", "op": "not-record-only"
    });
    let (status, unavailable) =
        ask(address, "POST", "/fluid/api/posts", Some(&richer), &brain).await;
    assert_eq!(status, 503, "{unavailable}");
    assert_eq!(unavailable["kind"], "CapabilityUnavailable");
    assert_eq!(unavailable["capability"], "record-only-post-shape");

    let small = timed_posts(address, &brain, &ids, "small").await;
    let grown = grow_unrelated(&root, 2_000);
    assert_eq!(grown["turns"], 2_000);
    let large = timed_posts(address, &brain, &ids, "large").await;
    eprintln!(
        "Record-only post over +{} unrelated Turns: {:?} -> {:?}",
        grown["turns"], small, large
    );
    assert!(
        large <= small.saturating_mul(10).max(Duration::from_millis(50)),
        "tenfold unrelated-history guard: {small:?} -> {large:?}"
    );
}

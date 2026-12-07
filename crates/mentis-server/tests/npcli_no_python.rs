//! N5 with no Python anywhere: a Brain made and set up as `mentis brain create` and `mentis brain
//! bootstrap` do it, served by the Python-free route table. What Quiet reads shows the baseline
//! and the welcome tour, the server says what it is, and what the owner's console changes is in
//! force on the running server.

use std::path::{Path, PathBuf};
use std::time::Duration;

use mentis_install::bootstrap::{Setup, bootstrap};
use mentis_install::owner_auth::Credential;
use mentis_record::pyjson::Py;
use mentis_server::front::{self, Config};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

async fn get(address: std::net::SocketAddr, path: &str, token: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream
        .write_all(
            format!(
                "GET {path} HTTP/1.1\r\nHost: {address}\r\nX-Mentis-Client: 1\r\n\
                 Authorization: Bearer {token}\r\nConnection: close\r\n\r\n"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.unwrap();
    let response = String::from_utf8_lossy(&response);
    let (head, body) = response.split_once("\r\n\r\n").unwrap();
    let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
    (status, body.to_owned())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_brain_set_up_without_python_is_served_and_says_what_serves_it() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("npcli-no-python-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let root = dir.join("brain");
    mentis_record::Brain::create(&root).unwrap();
    mentis_install::initialize_new_brain(&root).unwrap();
    let answer = bootstrap(&root, &Setup::default()).unwrap();
    let tour = answer
        .get("tour")
        .and_then(|tour| tour.get("conversation"))
        .and_then(Py::as_str)
        .unwrap()
        .to_owned();
    let dist = dir.join("dist");
    std::fs::create_dir_all(&dist).unwrap();
    std::fs::write(dist.join("index.html"), "<index>").unwrap();
    std::fs::write(
        dist.join("render-check.js"),
        "var MentisRenderCheck = {\
         extractPost: function () { return {objects: []} },\
         checkRendering: function () { return {blocks: 0, errors: 0, warnings: 0, \
                                                problems: [], types: [], about: []} }};",
    )
    .unwrap();
    let credential = Credential::new(dir.join("brain.owner-auth.json"));
    credential
        .set_passphrase("a sufficiently long end to end passphrase")
        .unwrap();
    let token = credential.issue("bearer", "npcli").unwrap();
    let reader = front::brain::open::<front::brain::Opener>(&root).unwrap();

    // This integration-test binary contains one test, so its launch setting cannot race another.
    unsafe { std::env::set_var("MENTIS_DISPATCH", "rust") };
    unsafe { std::env::set_var("MENTIS_RUST_WRITES", mentis_install::runtime::CORE_WRITES) };
    unsafe { std::env::set_var("MENTIS_TAIL_DIR", &dir) };
    unsafe { std::env::remove_var("MENTIS_CODE_ROOT") };
    let running = front::start_with(
        Config {
            brain: root.clone(),
            workspace: dir.clone(),
            host: "127.0.0.1".into(),
            port: 0,
            // Nothing answers here: there is no Python.
            upstream: "127.0.0.1:1".parse().unwrap(),
            dist,
            route_table: Some(repo_root().join("crates/mentis-server/route-table.no-python.json")),
            secret: "npcli".into(),
            drain_limit: Duration::from_secs(2),
            mars: vec!["no-agent-runtime-is-installed".into()],
            lanes: None,
            public_origin: None,
        },
        reader.clone(),
    )
    .await
    .unwrap();
    let address = running.address;
    let serving = tokio::spawn(running.serve());

    let (status, body) = get(address, "/api/server", &token).await;
    assert_eq!(status, 200, "{body}");
    let said: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(said["corpus_id"], reader.corpus_id());
    assert_eq!(said["process"]["python"], Value::Null);
    assert_eq!(said["process"]["pid"], std::process::id());
    assert_eq!(said["process"]["port"], address.port());
    assert_eq!(said["corpus"], root.display().to_string());
    assert_eq!(said["draining"], Value::Null);

    let (status, body) = get(address, "/fluid/api/conversations?activity=1", &token).await;
    assert_eq!(status, 200, "{body}");
    assert!(
        body.contains(&tour),
        "the welcome tour is not listed: {body}"
    );
    let window = format!("/fluid/api/collections/conversation?id={tour}");
    let (status, body) = get(address, &window, &token).await;
    assert_eq!(status, 200, "{body}");
    let window: Value = serde_json::from_str(&body).unwrap();
    let ids: Vec<&str> = window["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item["id"].as_str())
        .collect();
    assert!(ids.len() > 10, "{body}");
    let posts = format!("/fluid/api/posts?ids={}", ids.join(","));
    let (status, body) = get(address, &posts, &token).await;
    assert_eq!(status, 200, "{body}");
    assert!(
        body.contains("image/png"),
        "the tour's screenshots are not in its posts: {body}"
    );
    let (status, body) = get(address, "/api/personas", &token).await;
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("Caretaker"), "{body}");

    let (status, body) = get(address, "/fluid/api/operations/board", &token).await;
    assert_eq!(status, 200, "Operations is native on a fresh Brain: {body}");
    let snapshot: Value = serde_json::from_str(&body).unwrap();
    assert!(snapshot["mentis"]["items"].is_array());
    assert_eq!(snapshot["meta"]["brain_id"], reader.corpus_id());

    // What the console ends is ended on the running server, with no restart.
    let (status, body) = get(address, "/api/owner/sessions", &token).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(credential.revoke_all(None).unwrap(), 1);
    let (status, body) = get(address, "/api/owner/sessions", &token).await;
    assert_eq!(status, 401, "{body}");

    serving.abort();
    let _ = serving.await;
    let _ = std::fs::remove_dir_all(&dir);
}

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use mentis_record::{Brain, BrainOpener};
use mentis_server::front::{self, Config};
use serde_json::Value as Json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

fn root() -> PathBuf {
    Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("perspective-front-{}", std::process::id()))
}

fn seed_mode(root: &Path, mode: Option<&str>) -> Json {
    let _ = std::fs::remove_dir_all(root);
    let exe = std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON");
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut command = std::process::Command::new(exe);
    if mode == Some("started-object") { command.env("MENTIS_FLUID_DIST", fixture_dist()); }
    command.arg(repo.join("crates/mentis-server/tests/support/perspective_read_seed.py"))
        .arg(root);
    if let Some(mode) = mode { command.arg(mode); }
    let made = command.current_dir(&repo)
        .env("PYTHONPATH", &repo)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()
        .unwrap();
    assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
    serde_json::from_slice(&made.stdout).unwrap()
}

fn seed(root: &Path) -> Json { seed_mode(root, None) }

fn oracle(root: &Path, mid: &str, topic: &str) -> Json {
    let exe = std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON");
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let read = std::process::Command::new(exe)
        .arg(repo.join("crates/mentis-server/tests/support/perspective_read_oracle.py"))
        .arg(root).arg(mid).arg(topic).current_dir(&repo)
        .env("PYTHONPATH", &repo).env("PYTHONDONTWRITEBYTECODE", "1")
        .output().unwrap();
    assert!(read.status.success(), "{}", String::from_utf8_lossy(&read.stderr));
    serde_json::from_slice(&read.stdout).unwrap()
}

fn intent_oracle(root: &Path, mid: &str, topic: &str, intent: &str) -> Json {
    let exe = std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON");
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let read = std::process::Command::new(exe)
        .arg(repo.join("crates/mentis-server/tests/support/perspective_read_oracle.py"))
        .arg(root).arg(mid).arg(topic).arg(intent).current_dir(&repo)
        .env("PYTHONPATH", &repo).env("PYTHONDONTWRITEBYTECODE", "1")
        .output().unwrap();
    assert!(read.status.success(), "{}", String::from_utf8_lossy(&read.stderr));
    serde_json::from_slice(&read.stdout).unwrap()
}

fn direct_oracle(root: &Path, mid: &str, topic: &str, body: &Json) -> Json {
    let exe = std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON");
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let read = std::process::Command::new(exe)
        .arg(repo.join("crates/mentis-server/tests/support/perspective_direct_answer.py"))
        .arg(root).arg(mid).arg(topic).arg(body.to_string()).current_dir(&repo)
        .env("PYTHONPATH", &repo).env("PYTHONDONTWRITEBYTECODE", "1")
        .output().unwrap();
    assert!(read.status.success(), "{}", String::from_utf8_lossy(&read.stderr));
    serde_json::from_slice(&read.stdout).unwrap()
}

async fn front(root: &Path) -> SocketAddr {
    std::fs::create_dir_all(root.join("dist")).unwrap();
    front_with(root, root.join("dist")).await
}

/// The UI build both sides read objects with (`render-check.js`), from the R1 fixtures.
fn fixture_dist() -> PathBuf {
    PathBuf::from(std::env::var_os("MENTIS_R1_FIXTURES").expect("MENTIS_R1_FIXTURES"))
        .join("py-b8e324c").join("apps").join("fluid-web").join("dist")
}

async fn front_with(root: &Path, dist: PathBuf) -> SocketAddr {
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = Config {
        brain: root.to_path_buf(), host: "127.0.0.1".into(), port: 0,
        upstream: upstream.local_addr().unwrap(), dist, route_table: None,
        secret: "perspective-front-test".into(), drain_limit: Duration::from_secs(2),
        mars: vec!["no-mars-here".into()], lanes: None, public_origin: None,
        workspace: root.to_path_buf(),
    };
    let reader = Brain::open(root).unwrap();
    let running = front::start_with(config, Arc::new(reader)).await.unwrap();
    let address = running.address;
    tokio::spawn(running.serve());
    let (mirror, _) = tokio::time::timeout(Duration::from_secs(1), upstream.accept())
        .await.unwrap().unwrap();
    drop(mirror);
    address
}

async fn post(address: SocketAddr, path: &str, body: &Json) -> (u16, Json) {
    let mut stream = TcpStream::connect(address).await.unwrap();
    let body = body.to_string();
    let request = format!("POST {path} HTTP/1.1\r\nHost: {}\r\nX-Mentis-Client: 1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", address, body.len(), body);
    stream.write_all(request.as_bytes()).await.unwrap();
    stream.shutdown().await.unwrap();
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).await.unwrap();
    let (head, body) = answer.split_at(answer.windows(4).position(|part| part == b"\r\n\r\n").unwrap() + 4);
    let status = std::str::from_utf8(head).unwrap().lines().next().unwrap()
        .split_whitespace().nth(1).unwrap().parse().unwrap();
    (status, serde_json::from_slice(body).unwrap())
}

async fn get(address: SocketAddr, path: &str) -> (u16, Json) {
    let mut stream = TcpStream::connect(address).await.unwrap();
    let request = format!("GET {path} HTTP/1.1\r\nHost: {}\r\nX-Mentis-Client: 1\r\nConnection: close\r\n\r\n", address);
    stream.write_all(request.as_bytes()).await.unwrap();
    stream.shutdown().await.unwrap();
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).await.unwrap();
    let (head, body) = answer.split_at(answer.windows(4).position(|part| part == b"\r\n\r\n").unwrap() + 4);
    let status = std::str::from_utf8(head).unwrap().lines().next().unwrap()
        .split_whitespace().nth(1).unwrap().parse().unwrap();
    (status, serde_json::from_slice(body).unwrap())
}

#[tokio::test(flavor = "multi_thread")]
async fn perspective_listing_detail_history_and_summary_freshness_stay_in_rust() {
    let root = root();
    let fixture = seed(&root);
    let address = front(&root).await;
    let mid = fixture["magnet"].as_str().unwrap();
    let ordinary = fixture["ordinary"].as_str().unwrap();
    let standing = fixture["standing"].as_str().unwrap();
    let intent = fixture["intent"].as_str().unwrap();

    let (status, listing) = get(address, &format!("/fluid/api/magnets/{mid}/perspectives?limit=1")).await;
    assert_eq!(status, 200, "{listing}");
    assert_eq!(listing, fixture["expected"]["listing"]);
    assert_eq!(listing["perspectives"].as_array().unwrap().len(), 1);
    assert!(listing["next"].is_string(), "{listing}");
    assert_eq!(listing["standing"], standing);
    assert_eq!(listing["selected"], ordinary);

    let (status, detail) = get(address, &format!("/fluid/api/magnets/{mid}/perspectives/{ordinary}")).await;
    assert_eq!(status, 200, "{detail}");
    assert_eq!(detail, fixture["expected"]["ordinary"]);
    assert_eq!(detail["name"], "Changes");
    assert_eq!(detail["current_question"]["text"], "What changed?");

    let (status, summary) = get(address, &format!("/fluid/api/magnets/{mid}/perspectives/{standing}")).await;
    assert_eq!(status, 200, "{summary}");
    assert_eq!(summary, fixture["expected"]["standing"]);
    assert_eq!(summary["freshness"]["status"], "current", "{summary}");

    let (status, history) = get(address, &format!("/fluid/api/magnets/{mid}/perspectives/{ordinary}/history?limit=2")).await;
    assert_eq!(status, 200, "{history}");
    assert_eq!(history, fixture["expected"]["history"]);
    assert_eq!(history["events"].as_array().unwrap().len(), 2);
    assert!(history["next"].is_string(), "{history}");

    let (status, prepared) = get(address,
        &format!("/fluid/api/magnets/{mid}/perspectives/{ordinary}/intents/{intent}")).await;
    assert_eq!(status, 200, "{prepared}");
    assert_eq!(prepared, fixture["expected"]["intent"]);
    assert_eq!(prepared["prepared"]["intent"], intent);
    assert_eq!(prepared["answers"].as_array().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn perspective_lifecycle_writes_and_replays_stay_in_rust() {
    let root = root().with_file_name(format!("perspective-write-{}", std::process::id()));
    let fixture = seed_mode(&root, Some("empty"));
    let credential = root.parent().unwrap().join(format!("{}.owner-auth.json", root.file_name().unwrap().to_string_lossy()));
    std::fs::write(credential, r#"{"format":1,"install":"native","mode":"trusted-local","sessions":[]}"#).unwrap();
    let address = front(&root).await;
    let mid = fixture["magnet"].as_str().unwrap();
    let brain = fixture["brain"].as_str().unwrap();
    let create = serde_json::json!({"brain": brain, "op": "create-1", "name": "Inquiry", "question": "What changed?"});
    let path = format!("/fluid/api/magnets/{mid}/perspectives");
    let (status, created) = post(address, &path, &create).await;
    assert_eq!(status, 200, "{created}");
    let topic = created["perspective"].as_str().unwrap();
    let (status, replayed) = post(address, &path, &create).await;
    assert_eq!(status, 200, "{replayed}");
    assert_eq!(replayed["perspective"], topic);
    assert_eq!(replayed["replayed"], true);

    let (status, renamed) = post(address,
        &format!("{path}/{topic}/rename"),
        &serde_json::json!({"brain": brain, "op": "rename-1", "name": "Changes"})).await;
    assert_eq!(status, 200, "{renamed}");
    let (status, questioned) = post(address,
        &format!("{path}/{topic}/question"),
        &serde_json::json!({"brain": brain, "op": "question-1", "text": "What changed since then?", "reason": "new evidence"})).await;
    assert_eq!(status, 200, "{questioned}");
    let (status, challenged) = post(address,
        &format!("{path}/{topic}/challenge"),
        &serde_json::json!({"brain": brain, "op": "challenge-1", "text": "Check the premise"})).await;
    assert_eq!(status, 200, "{challenged}");
    let (status, selected) = post(address,
        &format!("{path}/selected"),
        &serde_json::json!({"brain": brain, "op": "select-1", "perspective": topic})).await;
    assert_eq!(status, 200, "{selected}");
    let (status, retired) = post(address,
        &format!("{path}/{topic}/retire"),
        &serde_json::json!({"brain": brain, "op": "retire-1", "reason": "done"})).await;
    assert_eq!(status, 200, "{retired}");
    let (status, resumed) = post(address,
        &format!("{path}/{topic}/resume"),
        &serde_json::json!({"brain": brain, "op": "resume-1", "reason": "more work"})).await;
    assert_eq!(status, 200, "{resumed}");
    let (status, branch) = post(address,
        &format!("{path}/{topic}/branch"),
        &serde_json::json!({"brain": brain, "op": "branch-1", "name": "Branch", "question": "What else changed?"})).await;
    assert_eq!(status, 200, "{branch}");
    assert_ne!(branch["perspective"], topic);

    let standing_create = serde_json::json!({"brain": brain, "op": "standing-1", "name": "Summary",
        "question": "What has this Magnet gathered?", "standing": true});
    let (status, standing) = post(address, &path, &standing_create).await;
    assert_eq!(status, 200, "{standing}");
    let standing_topic = standing["perspective"].as_str().unwrap();
    let (status, standing_renamed) = post(address,
        &format!("{path}/{standing_topic}/rename"),
        &serde_json::json!({"brain": brain, "op": "standing-rename", "name": "Current summary"})).await;
    assert_eq!(status, 200, "{standing_renamed}");
    let mut standing_again = standing_create.clone();
    standing_again["op"] = Json::String("standing-2".into());
    let (status, existing) = post(address, &path, &standing_again).await;
    assert_eq!(status, 200, "{existing}");
    assert_eq!(existing["perspective"], standing_topic);
    assert_eq!(existing["existing"], true);
    assert_eq!(existing["event"]["event"], "rename");

    let (status, invalid_text) = post(address, &path,
        &serde_json::json!({"brain": brain, "op": "bad-text", "name": " ", "question": "valid"})).await;
    assert_eq!(status, 422, "{invalid_text}");
    assert_eq!(invalid_text["code"], "invalid-text");
    let (status, operation_required) = post(address, &path,
        &serde_json::json!({"brain": brain, "op": "", "name": "valid", "question": "valid"})).await;
    assert_eq!(status, 422, "{operation_required}");
    assert_eq!(operation_required["code"], "operation-required");

    let (status, detail) = get(address, &format!("{path}/{topic}")).await;
    assert_eq!(status, 200, "{detail}");
    assert_eq!(detail["name"], "Changes");
    assert_eq!(detail["retired"], false);
    assert!(detail["selected"].is_null());
    assert_eq!(detail["current_question"]["text"], "What changed since then?");
    let expected = oracle(&root, mid, topic);
    assert_eq!(detail, expected["detail"]);
    let (status, listing) = get(address, &path).await;
    assert_eq!(status, 200, "{listing}");
    assert_eq!(listing, expected["listing"]);
    let (status, history) = get(address, &format!("{path}/{topic}/history")).await;
    assert_eq!(status, 200, "{history}");
    assert_eq!(history, expected["history"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn perspective_intent_binding_stays_in_rust_and_python_reads_it() {
    let root = root().with_file_name(format!("perspective-bind-{}", std::process::id()));
    let fixture = seed(&root);
    let credential = root.parent().unwrap().join(format!("{}.owner-auth.json",
        root.file_name().unwrap().to_string_lossy()));
    std::fs::write(credential,
        r#"{"format":1,"install":"native","mode":"trusted-local","sessions":[]}"#).unwrap();
    let address = front(&root).await;
    let mid = fixture["magnet"].as_str().unwrap();
    let topic = fixture["ordinary"].as_str().unwrap();
    let intent = fixture["bind_intent"].as_str().unwrap();
    let request = fixture["bind_request"].as_str().unwrap();
    let path = format!("/fluid/api/magnets/{mid}/perspectives/{topic}/bind");
    let body = serde_json::json!({"brain": fixture["brain"], "op": "bind-native-1",
        "intent": intent, "request": request});

    let (status, bound) = post(address, &path, &body).await;
    assert_eq!(status, 200, "{bound}");
    assert_eq!(bound["intent"], intent);
    assert_eq!(bound["request"], request);
    assert_eq!(bound["event"]["event"], "bound");
    let (status, replayed) = post(address, &path, &body).await;
    assert_eq!(status, 200, "{replayed}");
    assert_eq!(replayed["replayed"], true);
    assert_eq!(replayed["event"], bound["event"]);

    let (status, read) = get(address,
        &format!("/fluid/api/magnets/{mid}/perspectives/{topic}/intents/{intent}")).await;
    assert_eq!(status, 200, "{read}");
    assert_eq!(read["binding"]["intent"], intent);
    assert_eq!(read["binding"]["request"], request);
    assert_eq!(read["binding"]["post"], bound["post"]);
    let python = intent_oracle(&root, mid, topic, intent);
    assert_eq!(python["intent"], read);

    let reconcile_path = format!("/fluid/api/magnets/{mid}/perspectives/{topic}/reconcile");
    let reconcile_body = serde_json::json!({"brain": fixture["brain"],
        "op": "reconcile-pending-native-1", "intent": intent, "purpose": "display"});
    let (status, pending) = post(address, &reconcile_path, &reconcile_body).await;
    assert_eq!(status, 200, "{pending}");
    assert_eq!(pending["status"], "pending");
    assert_eq!(pending["source"], "not-started");
    assert!(pending["execution"].is_null());
    assert!(pending["run"].is_null());
    assert!(pending["receipt"]["ref"].as_str().unwrap().starts_with("adm-"));
    let (status, replayed) = post(address, &reconcile_path, &reconcile_body).await;
    assert_eq!(status, 200, "{replayed}");
    assert_eq!(replayed["receipt"], pending["receipt"]);
    assert_eq!(replayed["replayed"], true);
    let python = intent_oracle(&root, mid, topic, intent);
    let reconciled = python["history"]["events"].as_array().unwrap().iter()
        .find(|event| event["event"] == "reconciled").unwrap();
    assert_eq!(reconciled["snapshot"], pending["receipt"]);
    assert_eq!(reconciled["data"]["status"], "pending");
}

#[tokio::test(flavor = "multi_thread")]
async fn ordinary_first_use_perspective_preparation_stays_in_rust() {
    let root = root().with_file_name(format!("perspective-prepare-{}", std::process::id()));
    let fixture = seed(&root);
    let credential = root.parent().unwrap().join(format!("{}.owner-auth.json",
        root.file_name().unwrap().to_string_lossy()));
    std::fs::write(credential,
        r#"{"format":1,"install":"native","mode":"trusted-local","sessions":[]}"#).unwrap();
    let address = front(&root).await;
    let mid = fixture["magnet"].as_str().unwrap();
    let topic = fixture["ordinary"].as_str().unwrap();
    let path = format!("/fluid/api/magnets/{mid}/perspectives/{topic}/prepare");
    let body = serde_json::json!({
        "brain": fixture["brain"], "op": "prepare-native-1",
        "question": fixture["question"], "batches": [fixture["batch"].clone()],
        "selections": []
    });
    let (status, prepared) = post(address, &path, &body).await;
    assert_eq!(status, 200, "{prepared}");
    assert_eq!(prepared["magnet"], mid);
    assert_eq!(prepared["perspective"], topic);
    assert_eq!(prepared["reach"], "work");
    assert_eq!(prepared["closure"]["count"], prepared["artifacts"].as_array().unwrap().len());
    assert_eq!(prepared["parts"].as_array().unwrap().len(), prepared["artifacts"].as_array().unwrap().len());
    assert_eq!(prepared["request_op"], format!("perspective-request:{}", prepared["intent"].as_str().unwrap()));

    let (status, replayed) = post(address, &path, &body).await;
    assert_eq!(status, 200, "{replayed}");
    assert_eq!(replayed["intent"], prepared["intent"]);
    assert_eq!(replayed["replayed"], true);
    let python = intent_oracle(&root, mid, topic, prepared["intent"].as_str().unwrap());
    assert_eq!(python["intent"]["prepared"], prepared);
}

#[tokio::test(flavor = "multi_thread")]
async fn ordinary_continuation_preparation_freezes_declared_and_durable_history() {
    let root = root().with_file_name(format!("perspective-prepare-continuation-{}",
        std::process::id()));
    let fixture = seed_mode(&root, Some("started"));
    let address = front(&root).await;
    let mid = fixture["magnet"].as_str().unwrap();
    let topic = fixture["ordinary"].as_str().unwrap();
    let path = format!("/fluid/api/magnets/{mid}/perspectives/{topic}/prepare");
    let body = serde_json::json!({
        "brain": fixture["brain"], "op": "prepare-continuation-native-1",
        "question": fixture["question"], "batches": [fixture["batch"].clone()],
        "selections": [], "declared_context": [fixture["declared"]["ref"].clone()],
        "continuation": true
    });
    let (status, prepared) = post(address, &path, &body).await;
    assert_eq!(status, 200, "{prepared}");
    let references = prepared["artifacts"].as_array().unwrap().iter()
        .filter_map(|artifact| artifact["ref"].as_str()).collect::<Vec<_>>();
    assert!(references.contains(&fixture["declared"]["ref"].as_str().unwrap()));
    assert!(references.contains(&fixture["expected"]["intent"]["answers"][0]["ref"]
        .as_str().unwrap()));
    assert!(prepared["closure"]["count"].as_u64().unwrap() > 5, "{prepared}");

    let python = intent_oracle(&root, mid, topic, prepared["intent"].as_str().unwrap());
    assert_eq!(python["intent"]["prepared"], prepared);
}

#[tokio::test(flavor = "multi_thread")]
async fn ordinary_preparation_requalifies_and_freezes_a_prior_answer() {
    let root = root().with_file_name(format!("perspective-prepare-prior-{}",
        std::process::id()));
    let fixture = seed_mode(&root, Some("started"));
    let address = front(&root).await;
    let mid = fixture["magnet"].as_str().unwrap();
    let topic = fixture["ordinary"].as_str().unwrap();
    let intent = fixture["bind_intent"].as_str().unwrap();
    let execution = fixture["started"]["execution"].as_str().unwrap();
    let base = format!("/fluid/api/magnets/{mid}/perspectives/{topic}");

    let (status, qualified) = post(address, &format!("{base}/reconcile"),
        &serde_json::json!({"brain": fixture["brain"], "op": "prior-qualify-1",
            "intent": intent, "execution": execution, "purpose": "display",
            "declared_context": [fixture["declared"]["ref"].clone()]})).await;
    assert_eq!(status, 200, "{qualified}");
    assert_eq!(qualified["status"], "qualified", "{qualified}");
    let (status, frozen) = post(address, &format!("{base}/finalize"),
        &serde_json::json!({"brain": fixture["brain"], "op": "prior-finalize-1",
            "intent": intent, "execution": execution, "answer": fixture["reply"]})).await;
    assert_eq!(status, 200, "{frozen}");

    let (status, prepared) = post(address, &format!("{base}/prepare"),
        &serde_json::json!({"brain": fixture["brain"], "op": "prepare-prior-native-1",
            "question": fixture["question"], "batches": [fixture["batch"].clone()],
            "selections": [], "priors": [frozen["answer"]["ref"].clone()]})).await;
    assert_eq!(status, 200, "{prepared}");
    let references = prepared["artifacts"].as_array().unwrap().iter()
        .filter_map(|artifact| artifact["ref"].as_str()).collect::<Vec<_>>();
    assert!(references.contains(&frozen["answer"]["ref"].as_str().unwrap()));
    let python = intent_oracle(&root, mid, topic, prepared["intent"].as_str().unwrap());
    assert_eq!(python["intent"]["prepared"], prepared);
    let reuse = python["history"]["events"].as_array().unwrap().iter()
        .find(|event| event["event"] == "reconciled" && event["data"]["purpose"] == "reuse")
        .expect("reuse reconciliation");
    assert!(references.contains(&reuse["snapshot"]["ref"].as_str().unwrap()));
}

/// A prepare rechecks every prior answer through `reconcile(..., purpose="reuse")`. If that read
/// belongs to Python, the front must not have consumed the prepare body before it hands the
/// request upstream. This uses a prior whose asking Turn carries an object: the first front has an
/// object reader and freezes the answer; the second deliberately has no reader, so reuse forwards.
#[tokio::test(flavor = "multi_thread")]
async fn forwarded_prepare_reaches_python_with_its_whole_body() {
    let root = root().with_file_name(format!("perspective-prepare-forward-{}",
        std::process::id()));
    let fixture = seed_mode(&root, Some("started-object"));
    let mid = fixture["magnet"].as_str().unwrap();
    let topic = fixture["ordinary"].as_str().unwrap();
    let intent = fixture["bind_intent"].as_str().unwrap();
    let execution = fixture["started"]["execution"].as_str().unwrap();
    let base = format!("/fluid/api/magnets/{mid}/perspectives/{topic}");

    // First freeze a real, qualified prior with the object reader available.
    let first_upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let first = front::start_with(Config {
        brain: root.clone(), host: "127.0.0.1".into(), port: 0,
        upstream: first_upstream.local_addr().unwrap(), dist: fixture_dist(), route_table: None,
        secret: "perspective-prepare-forward-first".into(), drain_limit: Duration::from_secs(2),
        mars: vec!["no-mars-here".into()], lanes: None, public_origin: None,
        workspace: root.clone(),
    }, Arc::new(Brain::open(&root).unwrap())).await.unwrap();
    let first_address = first.address;
    let first_serving = tokio::spawn(first.serve());
    let (mirror, _) = tokio::time::timeout(Duration::from_secs(1), first_upstream.accept())
        .await.unwrap().unwrap();
    drop(mirror);
    let (status, qualified) = post(first_address, &format!("{base}/reconcile"),
        &serde_json::json!({"brain": fixture["brain"], "op": "forward-prior-qualify",
            "intent": intent, "execution": execution, "purpose": "display",
            "declared_context": [fixture["declared"]["ref"].clone(),
                fixture["object_artifact"].clone()]})).await;
    assert_eq!(status, 200, "{qualified}");
    assert_eq!(qualified["status"], "qualified", "{qualified}");
    let (status, frozen) = post(first_address, &format!("{base}/finalize"),
        &serde_json::json!({"brain": fixture["brain"], "op": "forward-prior-finalize",
            "intent": intent, "execution": execution, "answer": fixture["reply"]})).await;
    assert_eq!(status, 200, "{frozen}");
    let prior = frozen["answer"]["ref"].as_str().unwrap().to_owned();
    first_serving.abort();
    let _ = first_serving.await;

    // A fresh front has no cached extraction and no render bundle. Its reuse reconciliation asks
    // for the object's read-ahead, cannot perform it, and returns `NotOwned` to the proxy.
    let missing_dist = root.join("missing-dist");
    std::fs::create_dir_all(&missing_dist).unwrap();
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let second = front::start_with(Config {
        brain: root.clone(), host: "127.0.0.1".into(), port: 0,
        upstream: upstream.local_addr().unwrap(), dist: missing_dist, route_table: None,
        secret: "perspective-prepare-forward-second".into(), drain_limit: Duration::from_secs(2),
        mars: vec!["no-mars-here".into()], lanes: None, public_origin: None,
        workspace: root.clone(),
    }, Arc::new(Brain::open(&root).unwrap())).await.unwrap();
    let address = second.address;
    let serving = tokio::spawn(second.serve());
    let (mirror, _) = tokio::time::timeout(Duration::from_secs(1), upstream.accept())
        .await.unwrap().unwrap();
    drop(mirror);

    let body = serde_json::json!({
        "brain": fixture["brain"], "op": "prepare-forward-whole-body",
        "question": fixture["question"], "batches": [fixture["batch"].clone()],
        "selections": [], "priors": [prior]
    });
    let expected = body.to_string();
    let python = tokio::spawn(async move {
        let (mut stream, _) = upstream.accept().await.unwrap();
        let mut heard = Vec::new();
        let mut chunk = [0; 4096];
        loop {
            let got = stream.read(&mut chunk).await.unwrap();
            assert!(got > 0, "the forwarded request ended before its body");
            heard.extend_from_slice(&chunk[..got]);
            let Some(head_end) = heard.windows(4).position(|part| part == b"\r\n\r\n")
                .map(|at| at + 4) else { continue; };
            let head = String::from_utf8_lossy(&heard[..head_end]);
            let length = head.lines().find_map(|line| line.strip_prefix("Content-Length: "))
                .unwrap().trim().parse::<usize>().unwrap();
            if heard.len() < head_end + length { continue; }
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 15\r\nConnection: close\r\n\r\n{\"python\":true}")
                .await.unwrap();
            return heard[head_end..head_end + length].to_vec();
        }
    });
    let (status, answered) = post(address, &format!("{base}/prepare"), &body).await;
    assert_eq!(status, 200, "{answered}");
    assert_eq!(answered, serde_json::json!({"python": true}));
    assert_eq!(python.await.unwrap(), expected.as_bytes());
    serving.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn standing_summary_preparation_freezes_its_scoped_context_in_rust() {
    let root = root().with_file_name(format!("perspective-summary-prepare-{}",
        std::process::id()));
    let fixture = seed(&root);
    let address = front(&root).await;
    let mid = fixture["magnet"].as_str().unwrap();
    let topic = fixture["standing"].as_str().unwrap();
    let path = format!("/fluid/api/magnets/{mid}/perspectives/{topic}/prepare");
    let body = serde_json::json!({"brain": fixture["brain"], "op": "summary-prepare-native-1",
        "question": fixture["standing_question"], "batches": [fixture["batch"].clone()],
        "selections": []});
    let (status, prepared) = post(address, &path, &body).await;
    assert_eq!(status, 200, "{prepared}");
    assert!(prepared["requestInstructions"].as_str().unwrap().contains("Magnet as a whole"));
    assert!(prepared["summary_context"]["ref"].as_str().unwrap().starts_with("adm-"));
    assert_eq!(prepared["summary_basis"]["conversation"],
        fixture["expected"]["standing"]["freshness"]["current"]["conversation"]);
    let references = prepared["artifacts"].as_array().unwrap().iter()
        .filter_map(|artifact| artifact["ref"].as_str()).collect::<Vec<_>>();
    assert!(references.contains(&prepared["summary_context"]["ref"].as_str().unwrap()));
    let python = intent_oracle(&root, mid, topic, prepared["intent"].as_str().unwrap());
    assert_eq!(python["intent"]["prepared"], prepared);
    assert_eq!(python["summary_context"]["basis"], prepared["summary_basis"]);
    assert_eq!(python["summary_context"]["dependencies"], serde_json::json!([]));
    assert_eq!(python["summary_context"]["interpretations"][0]["text"], "It changed.");
    assert_eq!(python["summary_context"]["interpretations"][0]["role"],
        "prior interpretation; not independent original support");
}

#[tokio::test(flavor = "multi_thread")]
async fn standing_summary_finalization_preserves_presentation_and_freshness_basis() {
    let root = root().with_file_name(format!("perspective-summary-finalize-{}",
        std::process::id()));
    let fixture = seed_mode(&root, Some("summary"));
    let address = front(&root).await;
    let mid = fixture["magnet"].as_str().unwrap();
    let topic = fixture["standing"].as_str().unwrap();
    let started = &fixture["summary_started"];
    let path = format!("/fluid/api/magnets/{mid}/perspectives/{topic}/finalize");
    let body = serde_json::json!({"brain": fixture["brain"], "op": "summary-finalize-native-1",
        "intent": started["intent"], "execution": started["execution"],
        "answer": fixture["summary_reply"]});
    let (status, frozen) = post(address, &path, &body).await;
    assert_eq!(status, 200, "{frozen}");
    assert_eq!(frozen["receipt"]["status"], "qualified", "{frozen}");
    assert_eq!(frozen["event"]["data"]["title"], "Mission schedule");
    assert_eq!(frozen["event"]["data"]["excerpt"], "Launch plans remain provisional.");
    assert_eq!(frozen["event"]["data"]["account"],
        "# Mission schedule\n\nLaunch plans remain provisional.");
    assert_eq!(frozen["event"]["data"]["basis"]["summary_context"]["conversation"],
        fixture["expected"]["standing"]["freshness"]["current"]["conversation"]);

    let (status, detail) = get(address, &format!("/fluid/api/magnets/{mid}/perspectives/{topic}")).await;
    assert_eq!(status, 200, "{detail}");
    assert_eq!(detail["freshness"]["status"], "current", "{detail}");
}

#[tokio::test(flavor = "multi_thread")]
async fn first_extractively_written_standing_answer_stays_in_rust() {
    let root = root().with_file_name(format!("perspective-direct-answer-{}",
        std::process::id()));
    let oracle_root = root.with_file_name(format!("perspective-direct-answer-oracle-{}",
        std::process::id()));
    let fixture = seed_mode(&root, Some("direct"));
    let oracle_fixture = seed_mode(&oracle_root, Some("direct"));
    let oracle_answer = direct_oracle(&oracle_root, oracle_fixture["magnet"].as_str().unwrap(),
        oracle_fixture["standing"].as_str().unwrap(),
        &serde_json::json!({"op": "direct-answer-oracle-1"}));
    let address = front(&root).await;
    let mid = fixture["magnet"].as_str().unwrap();
    let topic = fixture["standing"].as_str().unwrap();
    let path = format!("/fluid/api/magnets/{mid}/perspectives/{topic}/answer");
    let body = serde_json::json!({"brain": fixture["brain"], "op": "direct-answer-native-1"});
    let (status, answer) = post(address, &path, &body).await;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(answer["standing"], true);
    assert_eq!(answer["provenance"], serde_json::json!({"grounded_in": "collection",
        "outside_authorized": [], "outside_reads": [], "explored_outside": false}));
    assert!(answer["text"].as_str().unwrap().contains("## Developments"), "{answer}");
    assert!(answer["answer"]["ref"].as_str().unwrap().starts_with("adm-"));
    for field in ["text", "support", "provenance", "method", "written_by"] {
        assert_eq!(answer[field], oracle_answer[field], "field {field}");
    }
    let lines = answer["lines"].as_array().unwrap();
    let oracle_lines = oracle_answer["lines"].as_array().unwrap();
    assert_eq!(lines.len(), oracle_lines.len());
    for (line, oracle_line) in lines.iter().zip(oracle_lines) {
        assert_eq!(line["text"], oracle_line["text"]);
        assert_eq!(line["cites"], oracle_line["cites"]);
    }
    let citations = answer["citations"].as_array().unwrap();
    let oracle_citations = oracle_answer["citations"].as_array().unwrap();
    assert_eq!(citations.len(), oracle_citations.len());
    for (citation, oracle_citation) in citations.iter().zip(oracle_citations) {
        for field in ["n", "title", "url", "kind"] {
            assert_eq!(citation.get(field), oracle_citation.get(field), "citation field {field}");
        }
    }
    let (status, replayed) = post(address, &path, &body).await;
    assert_eq!(status, 200, "{replayed}");
    assert_eq!(replayed["answer"], answer["answer"]);
    assert_eq!(replayed["replayed"], true);
    let (status, regenerated) = post(address, &path, &serde_json::json!({
        "brain": fixture["brain"], "op": "direct-answer-native-2", "regenerate": true})).await;
    assert_eq!(status, 200, "{regenerated}");
    assert_ne!(regenerated["answer"], answer["answer"]);
    assert_eq!(regenerated["basis"]["new_count"], 0);
    assert_eq!(regenerated["basis"]["since"], fixture["batch"]);
    let (status, unchanged) = post(address, &path, &serde_json::json!({
        "brain": fixture["brain"], "op": "direct-answer-native-3"})).await;
    assert_eq!(status, 422, "{unchanged}");
    assert_eq!(unchanged["code"], "nothing-new");
    let (status, detail) = get(address, &format!("/fluid/api/magnets/{mid}/perspectives/{topic}")).await;
    assert_eq!(status, 200, "{detail}");
    assert_eq!(detail["freshness"]["status"], "current", "{detail}");
    let python = oracle(&root, mid, topic);
    assert_eq!(python["latest_answer"]["text"], regenerated["text"]);
    assert_eq!(python["latest_answer"]["basis"], regenerated["basis"]);
    assert_eq!(python["latest_answer"]["support"], regenerated["support"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn fresh_extractive_question_records_its_revision_and_answer_in_rust() {
    let root = root().with_file_name(format!("perspective-direct-question-{}",
        std::process::id()));
    let oracle_root = root.with_file_name(format!("perspective-direct-question-oracle-{}",
        std::process::id()));
    let fixture = seed_mode(&root, Some("direct"));
    let oracle_fixture = seed_mode(&oracle_root, Some("direct"));
    let oracle_answer = direct_oracle(&oracle_root, oracle_fixture["magnet"].as_str().unwrap(),
        oracle_fixture["ordinary"].as_str().unwrap(), &serde_json::json!({
            "op": "direct-question-oracle-1", "text": "What changed now?",
            "reason": "new evidence"}));
    let address = front(&root).await;
    let mid = fixture["magnet"].as_str().unwrap();
    let topic = fixture["ordinary"].as_str().unwrap();
    let base = format!("/fluid/api/magnets/{mid}/perspectives/{topic}");
    let (status, answer) = post(address, &format!("{base}/answer"), &serde_json::json!({
        "brain": fixture["brain"], "op": "direct-question-native-1",
        "text": "What changed now?", "reason": "new evidence"})).await;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(answer["standing"], false);
    assert_eq!(answer["question"]["ref"], answer["event"]["data"]["question"]["ref"]);
    for field in ["text", "lines", "citations", "support", "provenance", "method", "written_by"] {
        assert_eq!(answer[field], oracle_answer[field], "field {field}");
    }
    let (status, detail) = get(address, &base).await;
    assert_eq!(status, 200, "{detail}");
    assert_eq!(detail["current_question"]["text"], "What changed now?");
    assert_eq!(detail["question"], answer["question"]);
    let (status, unchanged) = post(address, &format!("{base}/answer"), &serde_json::json!({
        "brain": fixture["brain"], "op": "direct-question-native-2"})).await;
    assert_eq!(status, 422, "{unchanged}");
    assert_eq!(unchanged["code"], "nothing-new");
    let python = oracle(&root, mid, topic);
    assert_eq!(python["latest_answer"]["question"], answer["question"]);
    assert_eq!(python["latest_answer"]["text"], answer["text"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn contentful_extractive_answer_matches_the_python_oracle() {
    let root = root().with_file_name(format!("perspective-direct-content-{}",
        std::process::id()));
    let oracle_root = root.with_file_name(format!("perspective-direct-content-oracle-{}",
        std::process::id()));
    let fixture = seed_mode(&root, Some("content"));
    let oracle_fixture = seed_mode(&oracle_root, Some("content"));
    let question = "What did Roman Space Telescope establish?";
    let oracle_answer = direct_oracle(&oracle_root, oracle_fixture["magnet"].as_str().unwrap(),
        oracle_fixture["ordinary"].as_str().unwrap(), &serde_json::json!({
            "op": "direct-content-oracle-1", "text": question}));
    let address = front(&root).await;
    let mid = fixture["magnet"].as_str().unwrap();
    let topic = fixture["ordinary"].as_str().unwrap();
    let (status, answer) = post(address,
        &format!("/fluid/api/magnets/{mid}/perspectives/{topic}/answer"),
        &serde_json::json!({"brain": fixture["brain"], "op": "direct-content-native-1",
            "text": question})).await;
    assert_eq!(status, 200, "{answer}");
    for field in ["text", "support", "provenance", "method", "written_by"] {
        assert_eq!(answer[field], oracle_answer[field], "field {field}");
    }
    let lines = answer["lines"].as_array().unwrap();
    let oracle_lines = oracle_answer["lines"].as_array().unwrap();
    assert_eq!(lines.iter().map(|line| &line["text"]).collect::<Vec<_>>(),
        oracle_lines.iter().map(|line| &line["text"]).collect::<Vec<_>>());
    let citations = answer["citations"].as_array().unwrap();
    let oracle_citations = oracle_answer["citations"].as_array().unwrap();
    assert_eq!(citations.len(), oracle_citations.len());
    for (citation, oracle_citation) in citations.iter().zip(oracle_citations) {
        for field in ["n", "title", "url"] {
            assert_eq!(citation[field], oracle_citation[field], "citation field {field}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn started_perspective_reconciliation_uses_recorded_delivery_and_reuses_its_receipt() {
    let root = root().with_file_name(format!("perspective-reconcile-{}", std::process::id()));
    let fixture = seed_mode(&root, Some("started"));
    let address = front(&root).await;
    let mid = fixture["magnet"].as_str().unwrap();
    let topic = fixture["ordinary"].as_str().unwrap();
    let intent = fixture["bind_intent"].as_str().unwrap();
    let path = format!("/fluid/api/magnets/{mid}/perspectives/{topic}/reconcile");
    let mut body = serde_json::json!({"brain": fixture["brain"],
        "op": "reconcile-started-native-1", "intent": intent, "purpose": "display",
        "declared_context": [fixture["declared"]["ref"].clone()]});

    let (status, first) = post(address, &path, &body).await;
    assert_eq!(status, 200, "{first}");
    assert_eq!(first["status"], "qualified", "{first}");
    assert_eq!(first["source"], "recorded-dispatch");
    assert_eq!(first["declared_context"], serde_json::json!([fixture["declared"]["ref"].clone()]));
    assert_eq!(first["execution"], fixture["started"]["execution"]);
    assert_eq!(first["run"], fixture["started"]["run"]);
    assert_eq!(first["required_unavailable"], serde_json::json!([]));
    assert_eq!(first["reachable_not_declared"], serde_json::json!([]));
    assert_eq!(first["closure"]["count"], 2);
    assert_eq!(first["closure"]["bytes"],
        fixture["expected"]["intent"]["prepared"]["manifest"]["size"].as_u64().unwrap()
            + fixture["declared"]["size"].as_u64().unwrap());

    body["op"] = Json::String("reconcile-started-native-2".into());
    body.as_object_mut().unwrap().remove("declared_context");
    let (status, again) = post(address, &path, &body).await;
    assert_eq!(status, 200, "{again}");
    assert_eq!(again["source"], "recorded-live-grant");
    assert_ne!(again["receipt"], first["receipt"]);
    body["op"] = Json::String("reconcile-started-native-3".into());
    let (status, identical) = post(address, &path, &body).await;
    assert_eq!(status, 200, "{identical}");
    assert_eq!(identical["receipt"], again["receipt"]);
    let python = intent_oracle(&root, mid, topic, intent);
    let receipts = python["history"]["events"].as_array().unwrap().iter()
        .filter(|event| event["event"] == "reconciled").count();
    assert_eq!(receipts, 2, "{python}");
}

#[tokio::test(flavor = "multi_thread")]
async fn explicit_native_continuation_reconciles_only_its_latest_work_reach_run() {
    let root = root().with_file_name(format!("perspective-continuation-{}", std::process::id()));
    let fixture = seed_mode(&root, Some("continuation"));
    let address = front(&root).await;
    let mid = fixture["magnet"].as_str().unwrap();
    let topic = fixture["ordinary"].as_str().unwrap();
    let intent = fixture["bind_intent"].as_str().unwrap();
    let path = format!("/fluid/api/magnets/{mid}/perspectives/{topic}/reconcile");
    let body = serde_json::json!({"brain": fixture["brain"], "op": "reconcile-continuation-1",
        "intent": intent, "execution": fixture["started"]["execution"], "purpose": "resume"});
    let (status, receipt) = post(address, &path, &body).await;
    assert_eq!(status, 200, "{receipt}");
    assert_eq!(receipt["status"], "qualified", "{receipt}");
    assert_eq!(receipt["request"], fixture["started"]["request"]);
    assert_ne!(receipt["request"], fixture["bind_request"]);
    assert_eq!(receipt["execution"], fixture["started"]["execution"]);
    assert_eq!(receipt["run"], fixture["started"]["run"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn ordinary_perspective_answer_is_frozen_and_read_back_from_rust() {
    let root = root().with_file_name(format!("perspective-finalize-{}", std::process::id()));
    let fixture = seed_mode(&root, Some("started"));
    let address = front(&root).await;
    let mid = fixture["magnet"].as_str().unwrap();
    let topic = fixture["ordinary"].as_str().unwrap();
    let intent = fixture["bind_intent"].as_str().unwrap();
    let execution = fixture["started"]["execution"].as_str().unwrap();

    let reconcile_path = format!("/fluid/api/magnets/{mid}/perspectives/{topic}/reconcile");
    let (status, reconciled) = post(address, &reconcile_path, &serde_json::json!({
        "brain": fixture["brain"], "op": "reconcile-before-finalize-1",
        "intent": intent, "execution": execution, "purpose": "display",
        "declared_context": [fixture["declared"]["ref"].clone()]
    })).await;
    assert_eq!(status, 200, "{reconciled}");
    assert_eq!(reconciled["status"], "qualified", "{reconciled}");

    let path = format!("/fluid/api/magnets/{mid}/perspectives/{topic}/finalize");
    let body = serde_json::json!({"brain": fixture["brain"], "op": "finalize-native-1",
        "intent": intent, "execution": execution, "answer": fixture["reply"]});
    let (status, frozen) = post(address, &path, &body).await;
    assert_eq!(status, 200, "{frozen}");
    assert_eq!(frozen["receipt"]["status"], "qualified", "{frozen}");
    assert_eq!(frozen["event"]["event"], "answered");
    assert_eq!(frozen["event"]["data"]["answer_post"], fixture["reply"]);
    assert_eq!(frozen["event"]["data"]["said_span"],
        serde_json::json!({"part": 0, "start": 0, "end": 21}));
    assert!(frozen["answer"]["ref"].as_str().unwrap().starts_with("adm-"));

    let (status, replayed) = post(address, &path, &body).await;
    assert_eq!(status, 200, "{replayed}");
    assert_eq!(replayed["answer"], frozen["answer"]);
    assert_eq!(replayed["event"], frozen["event"]);
    assert_eq!(replayed["replayed"], true);

    let read = intent_oracle(&root, mid, topic, intent);
    assert_eq!(read["intent"]["answers"], serde_json::json!([frozen["answer"].clone()]));
}

/// Python's reconcile over the record as Rust left it, writing nothing
/// (`perspective_reconcile_oracle.py`): Rust's receipt where the outcome is the same.
fn reconcile_oracle(root: &Path, mid: &str, topic: &str, body: &Json) -> Json {
    let exe = std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON");
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let read = std::process::Command::new(exe)
        .arg(repo.join("crates/mentis-server/tests/support/perspective_reconcile_oracle.py"))
        .arg(root).arg(mid).arg(topic).arg(body.to_string()).current_dir(&repo)
        .env("PYTHONPATH", &repo).env("PYTHONDONTWRITEBYTECODE", "1")
        .env("MENTIS_FLUID_DIST", fixture_dist())
        .output().unwrap();
    assert!(read.status.success(), "{}", String::from_utf8_lossy(&read.stderr));
    serde_json::from_slice(&read.stdout).unwrap()
}

/// F2 (m3offers' REFUTED #10): a reconcile whose request's asking Turn carries an `object` part
/// reads that reference ahead of its writer job and answers natively, offering the object's held
/// artifact exactly as Python's `artifacts.available` does; it used to forward to Python
/// (`objectref::held_artifact` with nothing read ahead).
#[tokio::test(flavor = "multi_thread")]
async fn reconcile_follows_an_object_reference_on_the_asking_turn_as_python_does() {
    let root = root().with_file_name(format!("perspective-reconcile-object-{}", std::process::id()));
    let fixture = seed_mode(&root, Some("started-object"));
    let address = front_with(&root, fixture_dist()).await;
    let mid = fixture["magnet"].as_str().unwrap();
    let topic = fixture["ordinary"].as_str().unwrap();
    let intent = fixture["bind_intent"].as_str().unwrap();
    let object_artifact = fixture["object_artifact"].as_str().unwrap();
    let path = format!("/fluid/api/magnets/{mid}/perspectives/{topic}/reconcile");
    for (n, declared) in [
        (1, serde_json::json!([fixture["declared"]["ref"].clone()])),
        (2, serde_json::json!([fixture["declared"]["ref"].clone(), object_artifact])),
    ] {
        for execution in [None, Some(fixture["started"]["execution"].clone())] {
            let mut body = serde_json::json!({"brain": fixture["brain"],
                "op": format!("reconcile-object-{n}-{}", execution.is_some()),
                "intent": intent, "purpose": "display", "declared_context": declared});
            if let Some(execution) = &execution { body["execution"] = execution.clone(); }
            let (status, rust) = post(address, &path, &body).await;
            assert_eq!(status, 200, "{rust}");
            assert_eq!(rust["request"], fixture["started"]["request"]);
            let offered = rust["available"].as_array().unwrap().iter()
                .filter_map(|why| why["ref"].as_str()).collect::<Vec<_>>();
            assert!(offered.contains(&object_artifact), "{rust}");
            // A reconcile records its receipt, and a recorded grant is what the next one reads
            // (`source` "recorded-live-grant", as `started_perspective_reconciliation_...`
            // shows): Python, run after, is compared with Rust's settled second answer.
            let first_op = body["op"].as_str().unwrap().to_owned();
            body["op"] = Json::String(format!("{first_op}-again"));
            let (status, rust) = post(address, &path, &body).await;
            assert_eq!(status, 200, "{rust}");
            body["op"] = Json::String(format!("{first_op}-python"));
            let python = reconcile_oracle(&root, mid, topic, &body);
            assert!(python.get("would_hold").is_none(),
                "Python reconciles to another outcome: {python} (Rust: {rust})");
            assert_eq!(python["receipt"], rust["receipt"]);
            for field in ["available", "status", "source", "grant", "required_unavailable",
                "reachable_not_declared", "closure", "errors", "request", "execution", "run"] {
                assert_eq!(python[field], rust[field], "{field}");
            }
        }
    }

    // Finalize reconciles again inside its own job (`purpose: attach`): the same reference is
    // read ahead for it, so it answers natively too, and Python reads the answer it froze.
    let execution = fixture["started"]["execution"].as_str().unwrap();
    let (status, frozen) = post(address, &format!("/fluid/api/magnets/{mid}/perspectives/{topic}/finalize"),
        &serde_json::json!({"brain": fixture["brain"], "op": "finalize-object-1",
            "intent": intent, "execution": execution, "answer": fixture["reply"]})).await;
    assert_eq!(status, 200, "{frozen}");
    let offered = frozen["receipt"]["available"].as_array().unwrap().iter()
        .filter_map(|why| why["ref"].as_str()).collect::<Vec<_>>();
    assert!(offered.contains(&object_artifact), "{frozen}");
    let read = intent_oracle(&root, mid, topic, intent);
    let answers = if frozen["answer"].is_null() { serde_json::json!([]) }
        else { serde_json::json!([frozen["answer"].clone()]) };
    assert_eq!(read["intent"]["answers"], answers);
}

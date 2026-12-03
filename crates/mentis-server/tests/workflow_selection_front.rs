//! A Workflow chosen in the composer is CARRIED (lane pmwf): the post the composer sends with
//! `governed` naming a Workflow is recorded with it, assigned under it, and its run is admitted and
//! composed under it -- through the existing request, admission and Workflow mechanisms, with no
//! Python behind the front. The same post with nothing chosen keeps today's default: the Workflow
//! placed on the conversation.
//!
//! The bodies are the composer's own (`bodyOf`): `dispatch[i].governed` for a request asked of
//! somebody, top-level `governed` for Ask Mentis; with nothing chosen, no `governed` at all.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use mentis_record::{Flow, Param, ReadClass, RecordReader};
use mentis_server::front::{self, Config};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn python() -> PathBuf {
    std::env::var_os("MENTIS_PARITY_PYTHON")
        .map(PathBuf::from)
        .expect("MENTIS_PARITY_PYTHON names the oracle")
}

fn seed() -> (PathBuf, Value) {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("workflow-selection-front-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let root = dir.join("brain");
    let done = Command::new(python())
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .arg(repo_root().join("crates/mentis-server/tests/support/workflow_selection_side.py"))
        .arg(&root)
        .output()
        .unwrap();
    assert!(
        done.status.success(),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
    (root, serde_json::from_slice(&done.stdout).unwrap())
}

/// One column of one operational row, by a query naming it `?1`.
fn one(reader: &dyn RecordReader, sql: &'static str, key: &str) -> Option<String> {
    let mut scope = reader.read_scope(ReadClass::Foreground).ok()?;
    let mut out = None;
    scope
        .query(sql, &[Param::Text(key)], &mut |row| {
            out = row.value(0)?.text().map(str::to_owned);
            Ok(Flow::Stop)
        })
        .ok()?;
    out
}

/// The request's own act detail: what was recorded when it was asked.
fn asked_detail(reader: &dyn RecordReader, request: &str) -> Value {
    let detail = one(
        reader,
        "SELECT detail FROM operational WHERE id = ?1",
        request,
    )
    .expect("the request is recorded");
    serde_json::from_str(&detail).unwrap()
}

/// The detail of the request's run start, once it has a returned result.
fn started_when_returned(reader: &dyn RecordReader, request: &str) -> Option<Value> {
    one(
        reader,
        "SELECT r.id FROM operational s JOIN operational r ON r.caused_by = s.id \
         WHERE s.act = 'execution-started' AND s.caused_by = ?1 AND r.act = 'result-returned' \
         LIMIT 1",
        request,
    )?;
    let detail = one(
        reader,
        "SELECT detail FROM operational WHERE act = 'execution-started' AND caused_by = ?1 \
         ORDER BY seq DESC LIMIT 1",
        request,
    )?;
    Some(serde_json::from_str(&detail).unwrap())
}

fn under(reader: &dyn RecordReader, request: &str) -> Vec<String> {
    let mut scope = reader.read_scope(ReadClass::Foreground).unwrap();
    let mut acts = Vec::new();
    scope
        .query(
            "SELECT act || ' ' || COALESCE(detail, '') FROM operational WHERE caused_by = ?1 \
             ORDER BY seq",
            &[Param::Text(request)],
            &mut |row| {
                acts.push(row.value(0)?.text().unwrap_or_default().to_owned());
                Ok(Flow::Continue)
            },
        )
        .unwrap();
    acts
}

async fn returned(reader: &dyn RecordReader, request: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(started) = started_when_returned(reader, request) {
            return started;
        }
        assert!(
            Instant::now() < deadline,
            "the request never returned a result: {:#?}",
            under(reader, request)
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn send(
    method: &str,
    path: &str,
    address: std::net::SocketAddr,
    brain: &str,
    body: Option<&Value>,
) -> (u16, Value) {
    let body = body.map(Value::to_string).unwrap_or_default();
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream
        .write_all(
            format!(
                "{method} {path} HTTP/1.1\r\nHost: {address}\r\nX-Mentis-Client: 1\r\nX-Mentis-Brain: {brain}\r\n\
                 Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.unwrap();
    let split = response
        .windows(4)
        .position(|bytes| bytes == b"\r\n\r\n")
        .unwrap();
    let status = std::str::from_utf8(&response[..split])
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let text = &response[split + 4..];
    (
        status,
        serde_json::from_slice(text).unwrap_or_else(|_| json!(String::from_utf8_lossy(text))),
    )
}

/// The ids of what the run was composed under, as installed on its start.
fn composed_under(started: &Value) -> Vec<String> {
    started["dispatch_admission"]["governing_components"]
        .as_array()
        .unwrap_or_else(|| panic!("the start records what it was composed under: {started}"))
        .iter()
        .filter_map(|component| component["id"].as_str().map(str::to_owned))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_workflow_chosen_in_the_composer_is_carried_and_none_keeps_the_default() {
    let (root, ids) = seed();
    let (chosen, placed) = (
        ids["chosen"].as_str().unwrap(),
        ids["placed"].as_str().unwrap(),
    );
    let dist = root.join("dist");
    std::fs::create_dir_all(&dist).unwrap();
    std::fs::write(dist.join("index.html"), "<index>").unwrap();
    let credential = root.parent().unwrap().join(format!(
        "{}.owner-auth.json",
        root.file_name().unwrap().to_string_lossy()
    ));
    std::fs::write(&credential, r#"{"format":1,"mode":"trusted-local"}"#).unwrap();
    let reader = front::brain::open::<front::brain::Opener>(&root).unwrap();
    let brain = front::brain::key(&root, reader.as_ref()).unwrap().unwrap();

    // This integration-test binary contains one test, so its launch setting cannot race another.
    unsafe { std::env::set_var("MENTIS_DISPATCH", "rust") };
    let running = front::start_with(
        Config {
            brain: root.clone(),
            workspace: root.clone(),
            host: "127.0.0.1".into(),
            port: 0,
            upstream: "127.0.0.1:9".parse().unwrap(),
            dist,
            route_table: Some(repo_root().join("crates/mentis-server/route-table.no-python.json")),
            secret: "workflow-selection-front".into(),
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

    // What the composer sends for "@plain fix the cache", with and without a Workflow chosen.
    let asked = |op: &str, governed: Option<&[&str]>| {
        let mut spec = json!({"participant": ids["plain"], "runtime": null, "model": null,
            "effort": null, "persona": null, "new_instance": false, "coordinate": false});
        if let Some(workflows) = governed {
            spec["governed"] = json!(workflows);
        }
        json!({"author": ids["owner"], "parts": [{"type": "text", "text": "Fix the cache."}],
            "text": "Fix the cache.", "addressed_to": [ids["plain"]], "topics": [],
            "because": null, "action": "ask-participant", "conversation": ids["c"], "op": op,
            "dispatch": [spec]})
    };

    // 1. CHOSEN: recorded with the request, assigned under it, and the run composed under it.
    let (status, answer) = send(
        "POST",
        "/fluid/api/posts",
        address,
        &brain,
        Some(&asked("chosen-1", Some(&[chosen]))),
    )
    .await;
    assert_eq!(status, 200, "{answer}");
    let request = answer["expectations"][0].as_str().unwrap().to_owned();
    assert_eq!(
        asked_detail(reader.as_ref(), &request)["governed"],
        json!([chosen]),
        "the chosen Workflow is recorded on the request"
    );
    let started = returned(reader.as_ref(), &request).await;
    assert_eq!(
        started["dispatch_admission"]["governed"],
        json!([chosen]),
        "the run is admitted under the chosen Workflow: {started}"
    );
    assert!(
        composed_under(&started).iter().any(|id| id == chosen),
        "the run is composed with the chosen Workflow: {started}"
    );
    let (status, work) = send(
        "GET",
        &format!("/api/work/{request}"),
        address,
        &brain,
        None,
    )
    .await;
    assert_eq!(status, 200, "{work}");
    assert_eq!(work["workflow"]["origin"], "named", "{work}");
    assert_eq!(work["workflow"]["current"][0]["entry"], chosen, "{work}");
    assert_eq!(
        work["workflow"]["current"].as_array().map(Vec::len),
        Some(1),
        "{work}"
    );

    // 2. NOTHING CHOSEN: no `governed` recorded, and the conversation's placed Workflow governs,
    //    exactly as before this change.
    let (status, answer) = send(
        "POST",
        "/fluid/api/posts",
        address,
        &brain,
        Some(&asked("default-1", None)),
    )
    .await;
    assert_eq!(status, 200, "{answer}");
    let plain = answer["expectations"][0].as_str().unwrap().to_owned();
    assert!(
        asked_detail(reader.as_ref(), &plain)
            .get("governed")
            .is_none(),
        "nothing chosen records nothing"
    );
    let started = returned(reader.as_ref(), &plain).await;
    assert_eq!(
        started["dispatch_admission"]["governed"],
        json!([]),
        "{started}"
    );
    let under_default = composed_under(&started);
    assert!(
        under_default.iter().any(|id| id == placed),
        "the default -- the placed Workflow -- still governs: {started}"
    );
    assert!(
        !under_default.iter().any(|id| id == chosen),
        "a Workflow chosen for another request does not leak into this one: {started}"
    );
    let (status, work) = send("GET", &format!("/api/work/{plain}"), address, &brain, None).await;
    assert_eq!(status, 200, "{work}");
    assert_eq!(work["workflow"]["origin"], "placed", "{work}");
    assert_eq!(work["workflow"]["current"][0]["entry"], placed, "{work}");

    // 2b. THE SERVER HAS NO "NO WORKFLOW" MODE: even an explicit empty governed list still
    //     receives placed and Whole-Brain governing material. The composer therefore must not
    //     offer a No Workflow choice or pretend that [] suppresses the default.
    let (status, answer) = send(
        "POST",
        "/fluid/api/posts",
        address,
        &brain,
        Some(&asked("empty-1", Some(&[]))),
    )
    .await;
    assert_eq!(status, 200, "{answer}");
    let empty = answer["expectations"][0].as_str().unwrap().to_owned();
    assert_eq!(
        asked_detail(reader.as_ref(), &empty)["governed"],
        json!([]),
        "the explicit empty list is recorded, but it is not a no-Workflow directive"
    );
    let started = returned(reader.as_ref(), &empty).await;
    assert!(
        composed_under(&started).iter().any(|id| id == placed),
        "placed Workflow composition still applies: {started}"
    );
    let (status, work) = send("GET", &format!("/api/work/{empty}"), address, &brain, None).await;
    assert_eq!(status, 200, "{work}");
    assert_eq!(work["workflow"]["origin"], "placed", "{work}");
    assert_eq!(work["workflow"]["current"][0]["entry"], placed, "{work}");

    // 3. ASK MENTIS with a Workflow chosen: the carrier's request is assigned under it.
    let ask = json!({"author": ids["owner"], "parts": [{"type": "text", "text": "Anybody?"}],
        "text": "Anybody?", "addressed_to": [], "topics": [], "because": null,
        "action": "ask-mentis", "conversation": ids["c"], "op": "ask-chosen", "dispatch": [],
        "governed": [chosen]});
    let (status, carried) = send("POST", "/fluid/api/posts", address, &brain, Some(&ask)).await;
    assert_eq!(status, 200, "{carried}");
    assert_eq!(carried["operation"]["carrier"], ids["intake"], "{carried}");
    let intake = carried["operation"]["expectation"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        asked_detail(reader.as_ref(), &intake)["governed"],
        json!([chosen]),
        "Ask Mentis records the chosen Workflow on the carrier's request: {carried}"
    );
    let started = returned(reader.as_ref(), &intake).await;
    assert_eq!(
        started["dispatch_admission"]["governed"],
        json!([chosen]),
        "{started}"
    );

    // 4. AUTHORITY: a Workflow that does not stand is refused before anything is written, as
    //    naming one has always been.
    let (status, refused) = send(
        "POST",
        "/fluid/api/posts",
        address,
        &brain,
        Some(&asked("unheld-1", Some(&["ent-ffffffffffff"]))),
    )
    .await;
    assert_ne!(
        status, 200,
        "naming material the Brain doesn't hold is refused: {refused}"
    );

    serving.abort();
}

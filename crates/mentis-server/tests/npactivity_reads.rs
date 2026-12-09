//! Parity and Python-free E2E tests for lane `npactivity`:
//! - `GET /fluid/api/needs-you/decisions`
//! - `GET /api/runs/<run>/feed`
//! - `GET /fluid/api/runs?ids=`
//! - `GET /fluid/api/work?ids=`
//! - `GET /fluid/api/needs-you/about`
//! - `GET /fluid/api/home/activity`

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;
use std::time::Instant;

use mentis_ops::window::Window;
use mentis_record::{Brain, BrainOpener, RecordReader};
use mentis_server::front::snapshot::Snapshots;
use mentis_server::front::{self, Config};
use mentis_server::handlers::{self, Ask, Context, Reply};
use mentis_server::mars::runs::Runs;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const OWNER_TOKEN: &str = "npactivity-owner-token";

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn python() -> PathBuf {
    if let Some(named) = std::env::var_os("MENTIS_PARITY_PYTHON") {
        return PathBuf::from(named);
    }
    let venv = PathBuf::from(
        std::env::var("MENTIS_R1_FIXTURES").expect("MENTIS_PARITY_PYTHON or MENTIS_R1_FIXTURES"),
    )
    .join("venv");
    if cfg!(windows) {
        venv.join("Scripts").join("python.exe")
    } else {
        venv.join("bin").join("python")
    }
}

fn side(args: &[&str]) -> Value {
    let root = repo_root();
    let script = root.join("crates/mentis-server/tests/support/npactivity_side.py");
    let done = Command::new(python())
        .arg(&script)
        .args(args)
        .current_dir(&root)
        .env("PYTHONPATH", &root)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .output()
        .expect("Python oracle starts");
    assert!(done.status.success(), "npactivity_side.py {args:?} failed");
    serde_json::from_slice(&done.stdout).expect("oracle outputs JSON")
}

/// Run state as a front that dispatches holds it from its start: said, and nothing running.
fn said_runs() -> Arc<Runs> {
    let runs = Arc::new(Runs::new());
    runs.native_drain(None, 0);
    runs
}

fn context(brain: &Path) -> Context {
    let record: Arc<dyn RecordReader> = Arc::new(Brain::open(brain).unwrap());
    let brain_key = front::brain::key(brain, &*record).map_err(|error| error.to_string());
    Context {
        dist: brain.with_file_name("no-dist"),
        brain: brain.to_path_buf(),
        record,
        brain_key,
        snapshots: Arc::new(Snapshots::held_without_record_for_server_test(said_runs())),
        window: Arc::new(Window::new(brain, &brain.with_file_name("no-dist"))),
        runs: Arc::new(mentis_ops::working_views::Registry::new(1)),
        needs_you: Arc::new(mentis_ops::working_views::Registry::new(1)),
        current_work: mentis_ops::current_work::CurrentWork::new(),
    }
}

fn rust_route(ctx: &Context, name: &str, path: &str, query: &str) -> Reply {
    let route = handlers::find(name).unwrap_or_else(|| panic!("missing route {name}"));
    (route.answer)(
        ctx,
        &Ask {
            gone: Arc::new(AtomicBool::new(false)),
            method: "GET".to_owned(),
            path: path.to_owned(),
            query: query.to_owned(),
            headers: Vec::new(),
        },
    )
}

fn rust_json(ctx: &Context, name: &str, path: &str, query: &str) -> Value {
    match rust_route(ctx, name, path, query) {
        Reply::Answer {
            status: 200,
            content_type: "application/json",
            body,
        } => serde_json::from_slice(&body).expect("native route answers JSON"),
        other => panic!("{name} did not answer natively: {other:?}"),
    }
}

fn first_byte_difference(left: &str, right: &str) -> String {
    let at = left
        .as_bytes()
        .iter()
        .zip(right.as_bytes())
        .position(|(left, right)| left != right)
        .unwrap_or_else(|| left.len().min(right.len()));
    let from = at.saturating_sub(40);
    let to_left = (at + 80).min(left.len());
    let to_right = (at + 80).min(right.len());
    format!(
        "first byte {at}; Rust len {}, Python len {}; Rust {:?}; Python {:?}",
        left.len(),
        right.len(),
        String::from_utf8_lossy(&left.as_bytes()[from..to_left]),
        String::from_utf8_lossy(&right.as_bytes()[from..to_right]),
    )
}

async fn http_send(
    address: std::net::SocketAddr,
    method: &str,
    target: &str,
    headers: &[(&str, &str)],
    body: Option<&Value>,
) -> (u16, Value) {
    let body = body.map(Value::to_string).unwrap_or_default();
    let mut raw = format!("{method} {target} HTTP/1.1\r\nHost: {address}\r\n");
    for (k, v) in headers {
        raw.push_str(&format!("{k}: {v}\r\n"));
    }
    if method != "GET" {
        raw.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        ));
    }
    raw.push_str("Connection: close\r\n\r\n");
    raw.push_str(&body);
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream.write_all(raw.as_bytes()).await.unwrap();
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
    (
        status,
        serde_json::from_slice(&response[split + 4..]).unwrap_or(Value::Null),
    )
}

#[test]
fn needs_you_decisions_matches_python_byte_for_byte() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("npactivity-ny-decisions-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let root = dir.join("brain");
    std::fs::create_dir_all(&root).unwrap();
    let ids = side(&["seed-decisions", root.to_str().unwrap()]);
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();

    let ctx = context(&root);
    let too_many = (0..65)
        .map(|i| format!("opr-{i:06x}"))
        .collect::<Vec<_>>()
        .join(",");
    let cases = vec![
        (
            "multi-question form by post",
            format!("post={}", s("p_form")),
        ),
        (
            "standalone decision by post",
            format!("post={}", s("p_single")),
        ),
        (
            "plain post with no decisions",
            format!("post={}", s("p_plain")),
        ),
        ("missing post", "post=ent-missing0000".to_owned()),
        ("non-post conversation id", format!("post={}", s("c1"))),
        ("erased post", format!("post={}", s("p_erased"))),
        (
            "form questions by ids",
            format!("ids={},{}", s("q1"), s("q2")),
        ),
        (
            "turnless decision by ids",
            format!("ids={}", s("exp_turnless")),
        ),
        ("erased decision by ids", format!("ids={}", s("exp_erased"))),
        (
            "mixed valid and missing ids",
            format!("ids={},opr-missing0000", s("exp_single")),
        ),
        ("missing both params", String::new()),
        ("blank ids param", "ids=".to_owned()),
        ("comma-only ids", "ids=,".to_owned()),
        (
            "blank ids falls through to post",
            format!("ids=&post={}", s("p_single")),
        ),
        ("over batch limit", format!("ids={too_many}")),
    ];

    for (label, query) in &cases {
        let target = if query.is_empty() {
            "/fluid/api/needs-you/decisions".to_owned()
        } else {
            format!("/fluid/api/needs-you/decisions?{query}")
        };
        let py = side(&["fluid-get", root.to_str().unwrap(), &target]);
        let py_status = py["status"].as_u64().unwrap() as u16;
        let py_body = py["body"].as_str().unwrap();

        match rust_route(
            &ctx,
            "needs-you-decisions",
            "/fluid/api/needs-you/decisions",
            query,
        ) {
            Reply::Answer {
                status,
                content_type: "application/json",
                body,
            } => {
                let rust_body = String::from_utf8(body).unwrap();
                assert_eq!(status, py_status, "{label}: status mismatch");
                assert_eq!(rust_body, py_body, "{label}: body mismatch");
                assert!(
                    !rust_body.contains("SECRET-ERASED"),
                    "{label}: erased content leaked: {rust_body}"
                );
            }
            other => panic!("{label}: expected Answer, got {other:?}"),
        }
    }

    // Recording a `brain-restored` act changes `brain.instance` identically in Python and Rust.
    let _ = side(&["add-restore", root.to_str().unwrap()]);
    let ctx_after = context(&root);
    let q = format!("post={}", s("p_form"));
    let target = format!("/fluid/api/needs-you/decisions?{q}");
    let py = side(&["fluid-get", root.to_str().unwrap(), &target]);
    let Reply::Answer { status, body, .. } = rust_route(
        &ctx_after,
        "needs-you-decisions",
        "/fluid/api/needs-you/decisions",
        &q,
    ) else {
        panic!("expected 200 after restore");
    };
    assert_eq!(status, 200);
    assert_eq!(
        String::from_utf8(body).unwrap(),
        py["body"].as_str().unwrap()
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn needs_you_decisions_python_free_fresh_brain_e2e() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "npactivity-ny-decisions-e2e-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let root = dir.join("brain");
    mentis_record::Brain::create(&root).unwrap();
    let (owner, welcome) = mentis_install::initialize_new_brain(&root).unwrap();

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

    let digest: String = Sha256::digest(OWNER_TOKEN.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    std::fs::write(
        dir.join("brain.owner-auth.json"),
        json!({
            "format": 1,
            "install": "npactivity-e2e",
            "passphrase": {},
            "sessions": [{"sha256": digest, "expires": 4_000_000_000_u64, "kind": "bearer"}]
        })
        .to_string(),
    )
    .unwrap();

    let reader = front::brain::open::<front::brain::Opener>(&root).unwrap();
    unsafe { std::env::set_var("MENTIS_DISPATCH", "rust") };
    unsafe { std::env::set_var("MENTIS_RUST_WRITES", mentis_install::runtime::CORE_WRITES) };
    let running = front::start_with(
        Config {
            brain: root.clone(),
            workspace: dir.clone(),
            host: "127.0.0.1".into(),
            port: 0,
            upstream: "127.0.0.1:9".parse().unwrap(),
            dist: dist.clone(),
            route_table: Some(repo_root().join("crates/mentis-server/route-table.no-python.json")),
            secret: "npactivity-e2e".into(),
            drain_limit: Duration::from_secs(2),
            mars: Vec::new(),
            lanes: None,
            public_origin: Some("https://npactivity.test".into()),
        },
        reader,
    )
    .await
    .unwrap();
    let addr = running.address;
    let serving = tokio::spawn(running.serve());

    let auth = format!("Bearer {OWNER_TOKEN}");
    let owner_hdrs = [("X-Mentis-Client", "1"), ("Authorization", auth.as_str())];

    // 1. Authority & door refusals on the Python-free front.
    let (status, _) = http_send(
        addr,
        "GET",
        "/fluid/api/needs-you/decisions?post=ent-1",
        &[("X-Mentis-Client", "1")],
        None,
    )
    .await;
    assert_eq!(status, 401, "unauthenticated owner read must be refused");

    let (status, _) = http_send(
        addr,
        "GET",
        "/fluid/api/needs-you/decisions?post=ent-1",
        &[("Authorization", auth.as_str())],
        None,
    )
    .await;
    assert_eq!(status, 403, "missing X-Mentis-Client must be refused");

    let (status, body) = http_send(
        addr,
        "GET",
        "/fluid/api/needs-you/decisions?post=ent-1",
        &[
            ("X-Mentis-Client", "1"),
            ("Authorization", auth.as_str()),
            ("X-Mentis-Worker", "some-grant"),
        ],
        None,
    )
    .await;
    assert_eq!(status, 403, "worker grant must be refused: {body}");
    assert_eq!(
        body["error"],
        "a worker grant authorises /api/worker and nothing else; what only the owner does is listed by `orient` as owner_only"
    );

    let (status, _) = http_send(
        addr,
        "GET",
        "/fluid/api/needs-you/about?items=1",
        &[("X-Mentis-Client", "1")],
        None,
    )
    .await;
    assert_eq!(status, 401, "unauthenticated Needs You about read");

    let (status, body) = http_send(
        addr,
        "GET",
        "/fluid/api/needs-you/about?items=1",
        &[
            ("X-Mentis-Client", "1"),
            ("Authorization", auth.as_str()),
            ("X-Mentis-Worker", "some-grant"),
        ],
        None,
    )
    .await;
    assert_eq!(status, 403, "worker grant on Needs You about: {body}");
    assert_eq!(
        body["error"],
        "a worker grant authorises /api/worker and nothing else; what only the owner does is listed by `orient` as owner_only"
    );

    // Manual worker sessions are deliberately unavailable on an exposed server.  The refusal
    // checks above therefore use the exposed front, then the actual local owner workflow uses
    // the same fresh Brain through the trusted-local front Quiet runs against.
    serving.abort();
    let _ = serving.await;
    let reader = front::brain::open::<front::brain::Opener>(&root).unwrap();
    let running = front::start_with(
        Config {
            brain: root.clone(),
            workspace: dir.clone(),
            host: "127.0.0.1".into(),
            port: 0,
            upstream: "127.0.0.1:9".parse().unwrap(),
            dist,
            route_table: Some(repo_root().join("crates/mentis-server/route-table.no-python.json")),
            secret: "npactivity-e2e-local".into(),
            drain_limit: Duration::from_secs(2),
            mars: Vec::new(),
            lanes: None,
            public_origin: None,
        },
        reader,
    )
    .await
    .unwrap();
    let addr = running.address;
    let serving = tokio::spawn(running.serve());

    // 2. Real Python-free flow: owner posts, agent opens session and requests a decision,
    //    owner reads `/fluid/api/needs-you/decisions`, answers using its `brain` binding,
    //    and re-reads the answered form.
    let (status, session) = http_send(
        addr,
        "POST",
        "/api/worker/session",
        &owner_hdrs,
        Some(&json!({"runtime": "codex", "host": "e2e-host"})),
    )
    .await;
    assert_eq!(status, 200, "worker session: {session}");
    let grant = session["grant"].as_str().unwrap();

    // Owner reads a missing post to verify native 404, then posts in Welcome.
    let (status, missing) = http_send(
        addr,
        "GET",
        "/fluid/api/needs-you/decisions?post=ent-doesnotexist",
        &owner_hdrs,
        None,
    )
    .await;
    assert_eq!(status, 404, "{missing}");

    let (status, posted) = http_send(
        addr,
        "POST",
        "/fluid/api/posts",
        &owner_hdrs,
        Some(&json!({
            "conversation": welcome,
            "author": owner,
            "text": "Kickoff note in Welcome",
            "action": "record-only",
            "op": "npactivity-kickoff-1",
        })),
    )
    .await;
    assert_eq!(status, 200, "post in welcome: {posted}");
    let post_id = posted["post"].as_str().unwrap();

    // A hand-started agent records adoptable material and asks the owner to adopt it. This is a
    // native decision request admitted by the manual-session scope.
    let (status, req_dec) = http_send(
        addr,
        "POST",
        "/api/worker",
        &[
            ("X-Mentis-Client", "1"),
            ("Authorization", auth.as_str()),
            ("X-Mentis-Worker", grant),
        ],
        Some(&json!({
            "op": "propose_material",
            "args": {
                "kind": "lesson",
                "body": {"text": "Prefer the stable release channel."},
                "basis": [post_id],
                "because": "choose release channel",
                "op_key": "npactivity-dec-1"
            }
        })),
    )
    .await;
    assert_eq!(status, 200, "propose_material: {req_dec}");
    let exp_id = req_dec["ask"].as_str().unwrap();

    // Owner reads `?ids=<exp_id>`, then follows the returned Turn through the post view too.
    let (status, by_ids) = http_send(
        addr,
        "GET",
        &format!("/fluid/api/needs-you/decisions?ids={exp_id}"),
        &owner_hdrs,
        None,
    )
    .await;
    assert_eq!(status, 200, "decisions by ids: {by_ids}");
    assert_eq!(by_ids["expectations"][0]["id"], exp_id);
    assert_eq!(by_ids["expectations"][0]["response_present"], false);
    let corpus_id = by_ids["brain"]["corpus_id"].as_str().unwrap();
    let instance = by_ids["brain"]["instance"].as_str().unwrap();
    assert!(!corpus_id.is_empty());
    assert_eq!(instance.len(), 16);
    assert!(by_ids["cursor"].is_string());

    // Owner reads `/fluid/api/needs-you/about?items=1` and `?ids=<exp_id>` Python-free.
    let (status, about_items) = http_send(
        addr,
        "GET",
        "/fluid/api/needs-you/about?items=1",
        &owner_hdrs,
        None,
    )
    .await;
    assert_eq!(status, 200, "needs-you/about?items=1: {about_items}");
    assert_eq!(about_items["brain"], by_ids["brain"]);
    assert_eq!(about_items["about"][0]["id"], exp_id);
    assert_eq!(about_items["about"][0]["kind"], "adoption");
    let decision_post = about_items["items"][0]["post"].as_str().unwrap();

    let (status, by_post) = http_send(
        addr,
        "GET",
        &format!("/fluid/api/needs-you/decisions?post={decision_post}"),
        &owner_hdrs,
        None,
    )
    .await;
    assert_eq!(status, 200, "decisions by post: {by_post}");
    assert_eq!(by_post["brain"], by_ids["brain"]);
    assert!(by_post["cursor"].is_string());
    assert_eq!(by_post["expectations"][0]["id"], exp_id);
    assert_eq!(by_post["expectations"][0]["response_present"], false);

    let (status, about_ids) = http_send(
        addr,
        "GET",
        &format!("/fluid/api/needs-you/about?ids={exp_id},opr-missing0000"),
        &owner_hdrs,
        None,
    )
    .await;
    assert_eq!(status, 200, "needs-you/about?ids=: {about_ids}");
    assert_eq!(about_ids["brain"], by_ids["brain"]);
    assert_eq!(about_ids["about"][0]["id"], exp_id);
    assert_eq!(
        about_ids["about"][1]["error"],
        "the record holds no such act"
    );

    // Owner answers the adoption decision using the native owner action and the Brain binding
    // derived from the read response.
    let brain_hdr = format!("{corpus_id}@{instance}");
    let entry = req_dec["entry"].as_str().unwrap();
    let (status, answered) = http_send(
        addr,
        "POST",
        &format!("/api/entries/{entry}/adopt"),
        &[
            ("X-Mentis-Client", "1"),
            ("Authorization", auth.as_str()),
            ("X-Mentis-Brain", brain_hdr.as_str()),
        ],
        Some(&json!({
            "attributed_to": owner,
            "because": "the owner chose the stable release channel"
        })),
    )
    .await;
    assert_eq!(status, 200, "answer decision: {answered}");

    // Re-read shows the decision answered, still bound to the exact same Brain.
    let (status, after) = http_send(
        addr,
        "GET",
        &format!("/fluid/api/needs-you/decisions?ids={exp_id}"),
        &owner_hdrs,
        None,
    )
    .await;
    assert_eq!(status, 200, "decisions after answer: {after}");
    assert_eq!(after["brain"], by_post["brain"]);
    assert_eq!(after["expectations"][0]["response_present"], true);

    serving.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn run_feed_matches_python_byte_for_byte_for_recorded_erased_and_held_runs() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("npactivity-run-feed-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let root = dir.join("brain");
    std::fs::create_dir_all(&root).unwrap();
    let ids = side(&["seed-runs", root.to_str().unwrap()]);
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();

    // 1. Unheld runs: ended, failed, recovered, open, missing, erased, plus `after` edge cases.
    let ctx = context(&root);
    let unheld_cases = vec![
        ("ended run", s("run_ended"), ""),
        ("ended run with after", s("run_ended"), "after=7"),
        ("failed run", s("run_failed"), ""),
        ("recovered run", s("run_recovered"), ""),
        ("open unheld run", s("run_open"), "after=3"),
        ("missing run", "opr-doesnotexist".to_owned(), "after=5"),
        ("negative after clamps to 0", s("run_open"), "after=-9"),
        (
            "invalid after falls back to 0",
            s("run_open"),
            "after=notanumber",
        ),
        ("erased run", s("run_erased"), ""),
    ];

    for (label, run_id, query) in &unheld_cases {
        let path = format!("/api/runs/{run_id}/feed");
        let target = if query.is_empty() {
            path.clone()
        } else {
            format!("{path}?{query}")
        };
        let py = side(&["api-get", root.to_str().unwrap(), &target]);
        let py_status = py["status"].as_u64().unwrap() as u16;
        let py_body = py["body"].as_str().unwrap();

        match rust_route(&ctx, "run-feed", &path, query) {
            Reply::Answer {
                status,
                content_type: "application/json",
                body,
            } => {
                let rust_body = String::from_utf8(body).unwrap();
                assert_eq!(status, py_status, "{label}: status mismatch");
                assert!(
                    rust_body == py_body,
                    "{label}: body mismatch: {}",
                    first_byte_difference(&rust_body, py_body)
                );
                assert!(
                    !rust_body.contains("SECRET-RUN"),
                    "{label}: erased content leaked: {rust_body}"
                );
            }
            other => panic!("{label}: expected Answer, got {other:?}"),
        }
    }

    // 2. Held run with full RunFeed events (messages, thoughts, tool calls + clip + locations +
    //    native worker, plan, usage_update, permission) AND a held run that also has a recorded end.
    let runs = said_runs();
    let run_open = s("run_open");
    let run_ended = s("run_ended");
    runs.dispatch(
        1,
        &json!({
            "runs": [
                {
                    "run": run_open,
                    "instance": "inst-open",
                    "opened_at": 100.0,
                    "performing_since": 101.5,
                    "ended_at": null,
                    "stop": null,
                    "outcome": null,
                    "permissions": [{"form": "opr-p1", "title": "Run tests"}]
                },
                {
                    "run": run_ended,
                    "instance": "inst-ended",
                    "opened_at": 50.0,
                    "performing_since": 51.0,
                    "ended_at": 60.0,
                    "stop": null,
                    "outcome": {"terminal": "end_turn"},
                    "permissions": []
                }
            ]
        })
        .to_string(),
    )
    .unwrap();
    runs.session_asked("inst-open");
    runs.session_opened("inst-open", "sess-open");

    let big_input = "x".repeat(2_050);
    runs.update_at(
        "sess-open",
        &json!({"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": "Checking "}}),
        102.0,
    );
    runs.update_at(
        "sess-open",
        &json!({"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": "workspace"}}),
        103.0,
    );
    runs.update_at(
        "sess-open",
        &json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "c1",
            "title": "Read Cargo.toml",
            "kind": "read",
            "status": "in_progress",
            "rawInput": {"payload": big_input},
            "locations": [{"path": "Cargo.toml"}, {"path": "crates/mentis-server/Cargo.toml"}]
        }),
        104.0,
    );
    runs.update_at(
        "sess-open",
        &json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "c1",
            "status": "completed",
            "rawOutput": "ok"
        }),
        105.0,
    );
    runs.update_at(
        "sess-open",
        &json!({
            "sessionUpdate": "plan",
            "entries": [
                {"content": "Step 1", "status": "completed", "priority": "high"},
                {"content": "Step 2", "status": "in_progress", "priority": "medium"}
            ]
        }),
        106.0,
    );
    runs.update_at(
        "sess-open",
        &json!({
            "sessionUpdate": "usage_update",
            "used": 1200,
            "size": 200000,
            "cost": {"amount": 0.02, "currency": "USD"}
        }),
        107.0,
    );
    runs.permission_answered_detail_on(
        "local",
        "sess-open",
        Some("Run tests"),
        None,
        Some("selected"),
        Some("mentis"),
        Some("allow_once"),
        108.0,
    );
    runs.update_at(
        "sess-open",
        &json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "All set."}}),
        109.0,
    );

    let live_oracle = json!({
        run_open.clone(): {
            "running": true,
            "performing_since": 101.5,
            "ended_at": null,
            "stop": null,
            "outcome": null,
            "permissions": [{"form": "opr-p1", "title": "Run tests"}],
            "events": [
                {"kind": "agent_thought_chunk", "at": 102.0, "data": {"content": {"type": "text", "text": "Checking "}}},
                {"kind": "agent_thought_chunk", "at": 103.0, "data": {"content": {"type": "text", "text": "workspace"}}},
                {"kind": "tool_call", "at": 104.0, "data": {
                    "tool_call_id": "c1",
                    "title": "Read Cargo.toml",
                    "kind": "read",
                    "status": "in_progress",
                    "raw_input": {"payload": big_input},
                    "locations": [{"path": "Cargo.toml"}, {"path": "crates/mentis-server/Cargo.toml"}]
                }},
                {"kind": "tool_call_update", "at": 105.0, "data": {
                    "tool_call_id": "c1",
                    "status": "completed",
                    "raw_output": "ok"
                }},
                {"kind": "plan", "at": 106.0, "data": {
                    "entries": [
                        {"content": "Step 1", "status": "completed", "priority": "high"},
                        {"content": "Step 2", "status": "in_progress", "priority": "medium"}
                    ]
                }},
                {"kind": "usage_update", "at": 107.0, "data": {
                    "used": 1200,
                    "size": 200000,
                    "cost": {"amount": 0.02, "currency": "USD"}
                }},
                {"kind": "permission", "at": 108.0, "data": {
                    "tool_call": {"title": "Run tests"},
                    "outcome": "selected",
                    "answered_by": "mentis",
                    "selected_option_id": "allow_once"
                }},
                {"kind": "agent_message_chunk", "at": 109.0, "data": {"text": "All set."}}
            ]
        },
        run_ended.clone(): {
            "running": false,
            "performing_since": 51.0,
            "ended_at": 60.0,
            "stop": null,
            "outcome": {"terminal": "end_turn"},
            "permissions": [],
            "events": []
        }
    })
    .to_string();

    let record: Arc<dyn RecordReader> = Arc::new(Brain::open(&root).unwrap());
    let brain_key = front::brain::key(&root, &*record).map_err(|error| error.to_string());
    let held_ctx = Context {
        dist: root.with_file_name("no-dist"),
        brain: root.clone(),
        record,
        brain_key,
        snapshots: Arc::new(Snapshots::held_without_record_for_server_test(runs)),
        window: Arc::new(Window::new(&root, &root.with_file_name("no-dist"))),
        runs: Arc::new(mentis_ops::working_views::Registry::new(1)),
        needs_you: Arc::new(mentis_ops::working_views::Registry::new(1)),
        current_work: mentis_ops::current_work::CurrentWork::new(),
    };

    for (label, run_id, query) in [
        ("held full feed", run_open.as_str(), ""),
        ("held incremental after=4", run_open.as_str(), "after=4"),
        ("held tail after=99", run_open.as_str(), "after=99"),
        ("held run with recorded end", run_ended.as_str(), ""),
    ] {
        let path = format!("/api/runs/{run_id}/feed");
        let target = if query.is_empty() {
            path.clone()
        } else {
            format!("{path}?{query}")
        };
        let py = side(&["api-get", root.to_str().unwrap(), &target, &live_oracle]);
        let py_status = py["status"].as_u64().unwrap() as u16;
        let py_body = py["body"].as_str().unwrap();

        match rust_route(&held_ctx, "run-feed", &path, query) {
            Reply::Answer {
                status,
                content_type: "application/json",
                body,
            } => {
                let rust_body = String::from_utf8(body).unwrap();
                assert_eq!(status, py_status, "{label}: status mismatch");
                assert_eq!(rust_body, py_body, "{label}: body mismatch");
            }
            other => panic!("{label}: expected Answer, got {other:?}"),
        }
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_feed_python_free_fresh_brain_e2e() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("npactivity-run-feed-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let root = dir.join("brain");
    mentis_record::Brain::create(&root).unwrap();
    let (owner, welcome) = mentis_install::initialize_new_brain(&root).unwrap();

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
    let digest: String = Sha256::digest(OWNER_TOKEN.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    std::fs::write(
        dir.join("brain.owner-auth.json"),
        json!({
            "format": 1,
            "install": "npactivity-feed-e2e",
            "passphrase": {},
            "sessions": [{"sha256": digest, "expires": 4_000_000_000_u64, "kind": "bearer"}]
        })
        .to_string(),
    )
    .unwrap();

    let reader = front::brain::open::<front::brain::Opener>(&root).unwrap();
    unsafe { std::env::set_var("MENTIS_DISPATCH", "rust") };
    unsafe { std::env::set_var("MENTIS_RUST_WRITES", mentis_install::runtime::CORE_WRITES) };
    let running = front::start_with(
        Config {
            brain: root.clone(),
            workspace: dir.clone(),
            host: "127.0.0.1".into(),
            port: 0,
            upstream: "127.0.0.1:9".parse().unwrap(),
            dist,
            route_table: Some(repo_root().join("crates/mentis-server/route-table.no-python.json")),
            secret: "npactivity-feed-e2e".into(),
            drain_limit: Duration::from_secs(2),
            mars: vec![
                python().to_string_lossy().into_owned(),
                repo_root()
                    .join("tests/fakes/mars_native_dispatch_stand_in.py")
                    .to_string_lossy()
                    .into_owned(),
            ],
            lanes: None,
            public_origin: Some("https://npactivity.test".into()),
        },
        reader,
    )
    .await
    .unwrap();
    let addr = running.address;
    let serving = tokio::spawn(running.serve());

    let auth = format!("Bearer {OWNER_TOKEN}");
    let owner_hdrs = [("X-Mentis-Client", "1"), ("Authorization", auth.as_str())];

    // Door & auth checks for `/api/runs/<run>/feed`.
    let (status, _) = http_send(
        addr,
        "GET",
        "/api/runs/opr-1/feed",
        &[("X-Mentis-Client", "1")],
        None,
    )
    .await;
    assert_eq!(status, 401);

    let (status, _) = http_send(
        addr,
        "GET",
        "/api/runs/opr-1/feed",
        &[("Authorization", auth.as_str())],
        None,
    )
    .await;
    assert_eq!(status, 403);

    let (status, body) = http_send(
        addr,
        "GET",
        "/api/runs/opr-1/feed",
        &[
            ("X-Mentis-Client", "1"),
            ("Authorization", auth.as_str()),
            ("X-Mentis-Worker", "some-grant"),
        ],
        None,
    )
    .await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(
        body["error"],
        "a worker grant authorises the four reads at /api/worker and nothing else; what only the owner does is listed by `orient` as owner_only"
    );

    // Add an agent participant, dispatch a run natively, wait for it to finish, read its feed.
    let (status, added) = http_send(
        addr,
        "POST",
        &format!("/api/conversations/{welcome}/participants"),
        &owner_hdrs,
        Some(&json!({"alias": "@Helper", "kind": "agent", "about": "test agent"})),
    )
    .await;
    assert_eq!(status, 200, "add participant: {added}");
    let helper = added["participant"].as_str().unwrap();

    let (status, asked) = http_send(
        addr,
        "POST",
        "/fluid/api/posts",
        &owner_hdrs,
        Some(&json!({
            "conversation": welcome,
            "author": owner,
            "text": "@Helper say hello",
            "action": "ask-participant",
            "parts": [{"type": "text", "text": "@Helper say hello"}],
            "addressed_to": [helper],
            "topics": [],
            "because": null,
            "op": "npactivity-ask-helper-1",
            "dispatch": [{
                "participant": helper,
                "runtime": null,
                "model": null,
                "effort": null,
                "persona": null,
                "new_instance": false,
                "coordinate": false
            }],
        })),
    )
    .await;
    assert_eq!(status, 200, "ask participant: {asked}");

    // Poll `/api/working` until a run appears and finishes, then verify `/api/runs/<run>/feed`.
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    let run_id = loop {
        let (status, working) = http_send(addr, "GET", "/api/working", &owner_hdrs, None).await;
        assert_eq!(status, 200, "working: {working}");
        if let Some(ended) = working["ended"].as_array().and_then(|a| a.first()) {
            break ended["run"].as_str().unwrap().to_owned();
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for native run to finish: {working}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    };

    let (status, feed) = http_send(
        addr,
        "GET",
        &format!("/api/runs/{run_id}/feed?after=0"),
        &owner_hdrs,
        None,
    )
    .await;
    assert_eq!(status, 200, "run feed: {feed}");
    assert_eq!(feed["run"], run_id);
    assert_eq!(
        feed["held_here"], true,
        "recently ended run is held in memory: {feed}"
    );
    assert!(feed["recorded"].is_object(), "recorded end present: {feed}");
    assert_eq!(feed["recorded"]["run"], run_id);
    assert!(feed["events"].is_array());

    // Unheld unknown run returns clean 200 not-held shape without Python.
    let (status, unheld) = http_send(
        addr,
        "GET",
        "/api/runs/opr-unknown000/feed?after=4",
        &owner_hdrs,
        None,
    )
    .await;
    assert_eq!(status, 200, "{unheld}");
    assert_eq!(unheld["held_here"], false);
    assert_eq!(unheld["next"], 4);

    // Also verify `GET /fluid/api/runs?ids=` on the same Python-free fresh Brain.
    let (status, fr_auth) = http_send(
        addr,
        "GET",
        &format!("/fluid/api/runs?ids={run_id}"),
        &[("X-Mentis-Client", "1")],
        None,
    )
    .await;
    assert_eq!(status, 401, "{fr_auth}");

    let (status, fr_grant) = http_send(
        addr,
        "GET",
        &format!("/fluid/api/runs?ids={run_id}"),
        &[
            ("X-Mentis-Client", "1"),
            ("Authorization", auth.as_str()),
            ("X-Mentis-Worker", "some-grant"),
        ],
        None,
    )
    .await;
    assert_eq!(status, 403, "{fr_grant}");
    assert_eq!(
        fr_grant["error"],
        "a worker grant authorises /api/worker and nothing else; what only the owner does is listed by `orient` as owner_only"
    );

    let (status, fr) = http_send(
        addr,
        "GET",
        &format!("/fluid/api/runs?ids={run_id},opr-missing0000"),
        &owner_hdrs,
        None,
    )
    .await;
    assert_eq!(status, 200, "fluid runs: {fr}");
    assert_eq!(fr["runs"][0]["id"], run_id);
    assert_eq!(fr["runs"][0]["participant"], helper);
    assert_eq!(fr["runs"][0]["runtime"], "native-stand-in");
    assert_eq!(fr["runs"][1]["error"], "the record holds no such act");

    // Quiet's Activity > Recent flow reads the ended run from Home's activity collection.
    let (status, recent_auth) = http_send(
        addr,
        "GET",
        "/fluid/api/home/activity",
        &[("X-Mentis-Client", "1")],
        None,
    )
    .await;
    assert_eq!(status, 401, "{recent_auth}");

    let (status, recent_grant) = http_send(
        addr,
        "GET",
        "/fluid/api/home/activity",
        &[
            ("X-Mentis-Client", "1"),
            ("Authorization", auth.as_str()),
            ("X-Mentis-Worker", "some-grant"),
        ],
        None,
    )
    .await;
    assert_eq!(status, 403, "{recent_grant}");
    assert_eq!(
        recent_grant["error"],
        "a worker grant authorises /api/worker and nothing else; what only the owner does is listed by `orient` as owner_only"
    );

    let (status, recent) = http_send(
        addr,
        "GET",
        "/fluid/api/home/activity?limit=1",
        &owner_hdrs,
        None,
    )
    .await;
    assert_eq!(status, 200, "home activity: {recent}");
    assert_eq!(recent["key"], "home:activity");
    assert_eq!(recent["items"][0], run_id);
    assert_eq!(recent["open"], 0);
    assert_eq!(recent["ended"], 1);
    assert!(recent["cursor"].is_string());

    // Also verify `GET /fluid/api/work?ids=` on the same Python-free fresh Brain.
    let exp_id = fr["runs"][0]["expectation"].as_str().unwrap();
    let (status, fw_auth) = http_send(
        addr,
        "GET",
        &format!("/fluid/api/work?ids={exp_id}"),
        &[("X-Mentis-Client", "1")],
        None,
    )
    .await;
    assert_eq!(status, 401, "{fw_auth}");

    let (status, fw_grant) = http_send(
        addr,
        "GET",
        &format!("/fluid/api/work?ids={exp_id}"),
        &[
            ("X-Mentis-Client", "1"),
            ("Authorization", auth.as_str()),
            ("X-Mentis-Worker", "some-grant"),
        ],
        None,
    )
    .await;
    assert_eq!(status, 403, "{fw_grant}");
    assert_eq!(
        fw_grant["error"],
        "a worker grant authorises /api/worker and nothing else; what only the owner does is listed by `orient` as owner_only"
    );

    let (status, fw) = http_send(
        addr,
        "GET",
        &format!("/fluid/api/work?ids={exp_id},{run_id},opr-missing0000"),
        &owner_hdrs,
        None,
    )
    .await;
    assert_eq!(status, 200, "fluid work: {fw}");
    assert_eq!(fw["work"][0]["id"], exp_id);
    assert_eq!(fw["work"][0]["trunk"], true);
    assert_eq!(fw["work"][0]["runs"][0], run_id);
    assert_eq!(fw["work"][1]["error"], "not a request");
    assert_eq!(fw["work"][2]["error"], "the record holds no such act");

    serving.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn home_activity_matches_python_byte_for_byte() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("npactivity-home-activity-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let root = dir.join("brain");
    std::fs::create_dir_all(&root).unwrap();
    let _ = side(&["seed-runs", root.to_str().unwrap()]);
    let ctx = context(&root);

    for (label, query) in [
        ("default page", ""),
        ("one item", "limit=1"),
        ("maximum page", "limit=200"),
        ("above maximum", "limit=999"),
        ("blank limit", "limit="),
        ("bad limit", "limit=nope"),
        ("zero limit", "limit=0"),
    ] {
        let target = if query.is_empty() {
            "/fluid/api/home/activity".to_owned()
        } else {
            format!("/fluid/api/home/activity?{query}")
        };
        let py = side(&["fluid-get", root.to_str().unwrap(), &target]);
        let py_status = py["status"].as_u64().unwrap() as u16;
        let py_body = py["body"].as_str().unwrap();
        match rust_route(&ctx, "home-activity", "/fluid/api/home/activity", query) {
            Reply::Answer {
                status,
                content_type: "application/json",
                body,
            } => {
                assert_eq!(status, py_status, "{label}: status mismatch");
                let rust_body = String::from_utf8(body).unwrap();
                assert!(rust_body == py_body, "{label}: body mismatch");
            }
            other => panic!("{label}: expected Answer, got {other:?}"),
        }
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn fluid_runs_matches_python_byte_for_byte() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("npactivity-fluid-runs-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let root = dir.join("brain");
    std::fs::create_dir_all(&root).unwrap();
    let ids = side(&["seed-runs", root.to_str().unwrap()]);
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();

    let ctx = context(&root);
    let all_ids = format!(
        "{},{},{},{},{},{},{},opr-missing0000",
        s("run_ended"),
        s("run_failed"),
        s("run_recovered"),
        s("run_open"),
        s("run_superseded"),
        s("run_erased"),
        s("req1"),
    );
    let too_many = (0..65)
        .map(|i| format!("opr-{i:06x}"))
        .collect::<Vec<_>>()
        .join(",");

    for (label, query) in [
        (
            "mixed batch of all run states + non-run + missing + erased",
            format!("ids={all_ids}"),
        ),
        ("missing ids param", String::new()),
        ("blank ids param", "ids=".to_owned()),
        ("over batch limit", format!("ids={too_many}")),
    ] {
        let target = if query.is_empty() {
            "/fluid/api/runs".to_owned()
        } else {
            format!("/fluid/api/runs?{query}")
        };
        let py = side(&["fluid-get", root.to_str().unwrap(), &target]);
        let py_status = py["status"].as_u64().unwrap() as u16;
        let py_body = py["body"].as_str().unwrap();

        match rust_route(&ctx, "fluid-runs", "/fluid/api/runs", &query) {
            Reply::Answer {
                status,
                content_type: "application/json",
                body,
            } => {
                let rust_body = String::from_utf8(body).unwrap();
                assert_eq!(status, py_status, "{label}: status mismatch");
                assert!(
                    rust_body == py_body,
                    "{label}: body mismatch: {}",
                    first_byte_difference(&rust_body, py_body)
                );
                assert!(
                    !rust_body.contains("SECRET-RUN"),
                    "{label}: erased content leaked: {rust_body}"
                );
            }
            other => panic!("{label}: expected Answer, got {other:?}"),
        }
    }

    // Held open run: verify `held_here`, `activity`, `stopping`, and live `state`/`words`.
    let runs = said_runs();
    let run_open = s("run_open");
    runs.dispatch(
        1,
        &json!({
            "runs": [{
                "run": run_open,
                "instance": "inst-open",
                "opened_at": 100.0,
                "performing_since": 101.0,
                "ended_at": null,
                "stop": {"by": "@brian", "why": "stop now"},
                "outcome": null,
                "permissions": []
            }]
        })
        .to_string(),
    )
    .unwrap();
    runs.session_asked("inst-open");
    runs.session_opened("inst-open", "sess-open");
    runs.update_at(
        "sess-open",
        &json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "t1",
            "title": "Read Cargo.toml",
            "kind": "read",
            "status": "in_progress"
        }),
        102.0,
    );
    let record: Arc<dyn RecordReader> = Arc::new(Brain::open(&root).unwrap());
    let brain_key = front::brain::key(&root, &*record).map_err(|error| error.to_string());
    let held_ctx = Context {
        dist: root.with_file_name("no-dist"),
        brain: root.clone(),
        record,
        brain_key,
        snapshots: Arc::new(Snapshots::held_without_record_for_server_test(runs)),
        window: Arc::new(Window::new(&root, &root.with_file_name("no-dist"))),
        runs: Arc::new(mentis_ops::working_views::Registry::new(1)),
        needs_you: Arc::new(mentis_ops::working_views::Registry::new(1)),
        current_work: mentis_ops::current_work::CurrentWork::new(),
    };
    let live_oracle = json!({
        run_open.clone(): {
            "obs": {
                "run": run_open,
                "instance": "inst-open",
                "opened_at": 100.0,
                "performing_since": 101.0,
                "last_event": {"kind": "tool_call", "at": 102.0, "what": "tool_call: Read Cargo.toml (in_progress)"},
                "ended_at": null,
                "stop": {"by": "@brian", "why": "stop now"},
                "outcome": null,
                "permission": null,
                "permissions": [],
                "activity": "Read Cargo.toml",
                "activity_at": 102.0,
                "workers": [],
                "running": true
            }
        }
    })
    .to_string();
    let query = format!("ids={run_open}");
    let target = format!("/fluid/api/runs?{query}");
    let py = side(&["fluid-get", root.to_str().unwrap(), &target, &live_oracle]);
    match rust_route(&held_ctx, "fluid-runs", "/fluid/api/runs", &query) {
        Reply::Answer {
            status: 200, body, ..
        } => {
            assert_eq!(
                String::from_utf8(body).unwrap(),
                py["body"].as_str().unwrap(),
                "held open run mismatch"
            );
        }
        other => panic!("expected 200 for held open run, got {other:?}"),
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn fluid_work_matches_python_byte_for_byte() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("npactivity-fluid-work-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let root = dir.join("brain");
    std::fs::create_dir_all(&root).unwrap();
    let ids = side(&["seed-work", root.to_str().unwrap()]);
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();

    let ctx = context(&root);
    let bad_addressees = [
        "exp_bad_object",
        "exp_bad_number",
        "exp_bad_fraction",
        "exp_bad_truth",
    ]
    .map(s)
    .join(",");
    let all_ids = format!(
        "{},{},{},{},{},{},{},{},{},{},{bad_addressees},opr-missing0000",
        s("exp_not_started"),
        s("exp_done"),
        s("exp_needs"),
        s("exp_dec"),
        s("exp_parent"),
        s("exp_child"),
        s("exp_grand"),
        s("exp_bad"),
        s("exp_erased"),
        s("run_done"),
    );
    let too_many = (0..65)
        .map(|i| format!("opr-{i:06x}"))
        .collect::<Vec<_>>()
        .join(",");

    for (label, query) in [
        (
            "mixed batch of trunks/children/decisions/erased/non-request/missing",
            format!("ids={all_ids}"),
        ),
        ("missing ids param", String::new()),
        ("blank ids param", "ids=".to_owned()),
        ("over batch limit", format!("ids={too_many}")),
    ] {
        let target = if query.is_empty() {
            "/fluid/api/work".to_owned()
        } else {
            format!("/fluid/api/work?{query}")
        };
        let py = side(&["fluid-get", root.to_str().unwrap(), &target]);
        let py_status = py["status"].as_u64().unwrap() as u16;
        let py_body = py["body"].as_str().unwrap();

        match rust_route(&ctx, "fluid-work", "/fluid/api/work", &query) {
            Reply::Answer {
                status,
                content_type: "application/json",
                body,
            } => {
                let rust_body = String::from_utf8(body).unwrap();
                assert_eq!(status, py_status, "{label}: status mismatch");
                assert_eq!(rust_body, py_body, "{label}: body mismatch");
                assert!(
                    !rust_body.contains("SECRET-WORK"),
                    "{label}: erased content leaked: {rust_body}"
                );
            }
            other => panic!("{label}: expected Answer, got {other:?}"),
        }
    }

    // A shape Python raises on outside the row: no row is made up for it, the batch is Python's.
    let more = side(&["add-unobject", root.to_str().unwrap()]);
    let unobject = more["exp_unobject"].as_str().unwrap();
    let query = format!("ids={},{unobject}", s("exp_done"));
    let py = side(&[
        "fluid-get",
        root.to_str().unwrap(),
        &format!("/fluid/api/work?{query}"),
    ]);
    assert_eq!(py["status"], 500, "{py}");
    assert_eq!(
        rust_route(&context(&root), "fluid-work", "/fluid/api/work", &query),
        Reply::NotOwned
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn run_readings_wait_until_something_has_said_what_is_running() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("npactivity-unsaid-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let root = dir.join("brain");
    std::fs::create_dir_all(&root).unwrap();
    let ids = side(&["seed-runs", root.to_str().unwrap()]);
    let run = ids["run_open"].as_str().unwrap();
    let request = ids["req1"].as_str().unwrap();

    let mut ctx = context(&root);
    ctx.snapshots = Arc::new(Snapshots::held_without_record_for_server_test(Arc::new(
        Runs::new(),
    )));
    for (name, path, query) in [
        ("fluid-runs", "/fluid/api/runs".to_owned(), format!("ids={run}")),
        ("fluid-work", "/fluid/api/work".to_owned(), format!("ids={request}")),
        ("run-feed", format!("/api/runs/{run}/feed"), String::new()),
    ] {
        assert_eq!(
            rust_route(&ctx, name, &path, &query),
            Reply::Unavailable,
            "{name} before any word of what is running"
        );
        assert!(
            matches!(
                rust_route(&context(&root), name, &path, &query),
                Reply::Answer { status: 200, .. }
            ),
            "{name} once said"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn needs_you_about_matches_python_byte_for_byte() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("npactivity-ny-about-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let root = dir.join("brain");
    std::fs::create_dir_all(&root).unwrap();
    let ids = side(&["seed-about", root.to_str().unwrap()]);
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();

    let ctx = context(&root);
    let all_ids = format!(
        "{},{},{},{},{},{},{},{},opr-missing0000",
        s("q1"),
        s("exp_adopt"),
        s("exp_findings"),
        s("exp_perm"),
        s("exp_input"),
        s("exp_clar"),
        s("exp_erased"),
        s("run"),
    );
    let too_many = (0..65)
        .map(|i| format!("opr-{i:06x}"))
        .collect::<Vec<_>>()
        .join(",");

    for (label, query) in [
        ("items=1 list + about + brain", "items=1".to_owned()),
        (
            "all about kinds + erased + non-request + missing",
            format!("ids={all_ids}"),
        ),
        ("missing params", String::new()),
        ("blank ids param", "ids=".to_owned()),
        ("over batch limit", format!("ids={too_many}")),
    ] {
        let target = if query.is_empty() {
            "/fluid/api/needs-you/about".to_owned()
        } else {
            format!("/fluid/api/needs-you/about?{query}")
        };
        let py = side(&["fluid-get", root.to_str().unwrap(), &target]);
        let py_status = py["status"].as_u64().unwrap() as u16;
        let py_body = py["body"].as_str().unwrap();

        match rust_route(
            &ctx,
            "needs-you-about",
            "/fluid/api/needs-you/about",
            &query,
        ) {
            Reply::Answer {
                status,
                content_type: "application/json",
                body,
            } => {
                let rust_body = String::from_utf8(body).unwrap();
                assert_eq!(status, py_status, "{label}: status mismatch");
                assert!(
                    rust_body == py_body,
                    "{label}: body mismatch: {}",
                    first_byte_difference(&rust_body, py_body)
                );
                assert!(
                    !rust_body.contains("SECRET-ABOUT"),
                    "{label}: erased content leaked: {rust_body}"
                );
            }
            other => panic!("{label}: expected Answer, got {other:?}"),
        }
    }

    // Python contains `_about`'s exception in the one malformed row. Keep this legacy shape out
    // of `items=1`, whose Needs You projection cannot itself read it.
    let bad_root = dir.join("bad-brain");
    std::fs::create_dir_all(&bad_root).unwrap();
    let bad_ids = side(&["seed-about-bad", bad_root.to_str().unwrap()]);
    let bad = bad_ids["exp_bad"].as_str().unwrap();
    let query = format!("ids={bad}");
    let target = format!("/fluid/api/needs-you/about?{query}");
    let py = side(&["fluid-get", bad_root.to_str().unwrap(), &target]);
    let bad_ctx = context(&bad_root);
    match rust_route(&bad_ctx, "needs-you-about", "/fluid/api/needs-you/about", &query) {
        Reply::Answer { status, body, .. } => {
            assert_eq!(status, py["status"].as_u64().unwrap() as u16);
            assert_eq!(String::from_utf8(body).unwrap(), py["body"].as_str().unwrap());
        }
        other => panic!("malformed about row: expected Answer, got {other:?}"),
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn existing_shared_reads_keep_erased_requests_structural_and_secret_free() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("npactivity-shared-erased-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);

    let decision_root = dir.join("decisions");
    std::fs::create_dir_all(&decision_root).unwrap();
    let decision_ids = side(&["seed-decisions", decision_root.to_str().unwrap()]);
    let erased = decision_ids["exp_erased"].as_str().unwrap();
    let decision_ctx = context(&decision_root);
    for (name, path, query) in [
        ("decisions", "/fluid/api/decisions", format!("ids={erased}")),
        ("needs-you-items", "/fluid/api/needs-you/items", String::new()),
        ("home-needs-you", "/fluid/api/home/needs-you", String::new()),
    ] {
        let target = if query.is_empty() {
            path.to_owned()
        } else {
            format!("{path}?{query}")
        };
        let py = side(&["fluid-get", decision_root.to_str().unwrap(), &target]);
        match rust_route(&decision_ctx, name, path, &query) {
            Reply::Answer { status, body, .. } => {
                let rust_body = String::from_utf8(body).unwrap();
                assert_eq!(status, py["status"].as_u64().unwrap() as u16, "{name}");
                assert_eq!(rust_body, py["body"].as_str().unwrap(), "{name}");
                assert!(!rust_body.contains("SECRET-ERASED"), "{name}: {rust_body}");
            }
            other => panic!("{name}: expected Answer, got {other:?}"),
        }
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn activity_reads_are_independent_of_tenfold_unrelated_history() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("npactivity-tenfold-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let root = dir.join("brain");
    std::fs::create_dir_all(&root).unwrap();
    let ids = side(&["seed-about", root.to_str().unwrap()]);
    let s = |key: &str| ids[key].as_str().unwrap();

    let cases = [
        (
            "needs-you-decisions",
            "/fluid/api/needs-you/decisions".to_owned(),
            format!("ids={}", s("q1")),
        ),
        (
            "needs-you-about",
            "/fluid/api/needs-you/about".to_owned(),
            format!("ids={}", s("q1")),
        ),
        (
            "run-feed",
            format!("/api/runs/{}/feed", s("run")),
            String::new(),
        ),
        (
            "fluid-runs",
            "/fluid/api/runs".to_owned(),
            format!("ids={}", s("run")),
        ),
        (
            "fluid-work",
            "/fluid/api/work".to_owned(),
            format!("ids={}", s("req")),
        ),
        (
            "home-activity",
            "/fluid/api/home/activity".to_owned(),
            String::new(),
        ),
    ];

    let small_ctx = context(&root);
    let mut small = Vec::new();
    for (name, path, query) in &cases {
        let began = Instant::now();
        let mut answer = rust_json(&small_ctx, name, path, query);
        let took = began.elapsed();
        // These two Fluid answers intentionally carry the record cursor. Unrelated appends move
        // that cursor but must not change the requested decision/about projection.
        answer.as_object_mut().map(|row| row.remove("cursor"));
        small.push((answer, took));
    }
    drop(small_ctx);

    let added = side(&["add-unrelated", root.to_str().unwrap(), "2000"]);
    assert_eq!(added["count"], 2000);
    let large_ctx = context(&root);
    for ((name, path, query), (expected, quick)) in cases.iter().zip(small) {
        let began = Instant::now();
        let mut actual = rust_json(&large_ctx, name, path, query);
        let slow = began.elapsed();
        actual.as_object_mut().map(|row| row.remove("cursor"));
        assert_eq!(
            actual, expected,
            "{name}: unrelated history changed the answer"
        );
        assert!(
            slow <= quick.saturating_mul(10) + Duration::from_millis(500),
            "{name}: tenfold unrelated-history guard: {quick:?} -> {slow:?}"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

/// Operations uses the same kept work and bounded native list adapters. Unrelated tail
/// appends do not rebuild its work or turn an empty observation into invented activity.
#[test]
fn operations_reuses_kept_work_after_unrelated_history() {
    use mentis_record::write::{ActRecord, Writer, WriterConfig};
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("ops-unrelated-{stamp}"));
    mentis_record::Brain::create(&root).unwrap();
    let (owner, _) = mentis_install::initialize_new_brain(&root).unwrap();
    let ctx = context(&root);
    let first = rust_json(&ctx, "ops-board", "/fluid/api/operations/board", "window=all&enrich=0");
    assert_eq!(ctx.current_work.stats().builds, 1);
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    writer.run(move |tx| {
        for n in 0..2000 {
            tx.append_act(&ActRecord {id:format!("opr-unrelated{n:08}"),at:1_900_000_000.0,
                actor:owner.clone(),act:"ops-fixture-unrelated".into(),..ActRecord::default()})?;
        }
        Ok(())
    }).unwrap();
    drop(writer);task.join();
    let after = rust_json(&ctx, "ops-board", "/fluid/api/operations/board", "window=all&enrich=0");
    assert_eq!(first["mentis"]["items"], after["mentis"]["items"]);
    assert_eq!(first["mentis"]["counts"], after["mentis"]["counts"]);
    assert_eq!(ctx.current_work.stats().builds, 1, "unrelated history does not rebuild work");
}

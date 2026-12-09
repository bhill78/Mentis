//! **Byte equality against Python for `GET /api/brain/overview`** (normalizing only the two
//! wall-clock timestamps `read_at` and `storage.measured_at`), cache/`?measure=1` semantics,
//! and a Python-free end-to-end test over `route-table.no-python.json` on a fresh `brain create`.

#[path = "../../mentis-rules/tests/support/mod.rs"]
mod support;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use mentis_ops::brain_overview::{BrainOverview, BrainOverviewArgs};
use mentis_ops::window::Window;
use mentis_ops::{ReadClass, ReadOp, ReadRequest};
use mentis_record::{Brain, BrainOpener, RecordReader};
use mentis_server::front::snapshot::Snapshots;
use mentis_server::front::{self, Config};
use mentis_server::handlers::{self, Ask, Context, Reply};
use mentis_server::mars::runs::Runs;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

fn side(args: &[&str]) -> String {
    let script = support::repo_root()
        .join("crates")
        .join("mentis-server")
        .join("tests")
        .join("support")
        .join("brain_overview_side.py");
    let done = support::python()
        .arg(script)
        .args(args)
        .output()
        .expect("Python starts");
    assert!(
        done.status.success(),
        "Python failed: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    String::from_utf8(done.stdout).expect("Python output is UTF-8")
}

fn context(brain: &Path) -> Context {
    let record: Arc<dyn RecordReader> = Arc::new(Brain::open(brain).unwrap());
    let brain_key = front::brain::key(brain, record.as_ref());
    Context {
        dist: brain.with_file_name("no-dist"),
        brain: brain.to_path_buf(),
        record,
        brain_key,
        snapshots: Arc::new(Snapshots::held_without_record_for_server_test(Arc::new(
            Runs::new(),
        ))),
        window: Arc::new(Window::new(brain, &brain.with_file_name("no-dist"))),
        runs: Arc::new(mentis_ops::working_views::Registry::new(1)),
        needs_you: Arc::new(mentis_ops::working_views::Registry::new(1)),
        current_work: mentis_ops::current_work::CurrentWork::new(),
    }
}

fn ask_overview(ctx: &Context, query: &str) -> Reply {
    let route = handlers::find("brain-overview").expect("brain-overview route registered");
    (route.answer)(
        ctx,
        &Ask {
            gone: Arc::new(AtomicBool::new(false)),
            method: "GET".to_owned(),
            path: "/api/brain/overview".to_owned(),
            query: query.to_owned(),
            headers: Vec::new(),
        },
    )
}

fn direct_overview(ctx: &Context, brain: &Path) -> String {
    format!(
        "{:?}",
        mentis_ops::run(
            &BrainOverview,
            &*ctx.record,
            ReadClass::Foreground,
            &ReadRequest {
                args: BrainOverviewArgs {
                    brain_root: brain.to_path_buf(),
                    bindings: mentis_server::source_bindings::store_path(brain),
                },
                cursor: None,
                limit: None,
                deadline: Instant::now() + Duration::from_secs(20),
            },
        )
    )
}

/// Replace only the two wall-clock floats (`read_at`, `storage.measured_at`) in a JSON string
/// while preserving exact key order and formatting for byte-for-byte comparison.
fn normalize_timestamps(raw: &str) -> String {
    let mut v = mentis_record::pyjson::loads(raw).expect("valid python json");
    assert!(matches!(
        v.get("read_at"),
        Some(mentis_record::pyjson::Py::Float(_))
    ));
    v.set("read_at", mentis_record::pyjson::Py::Float(0.0));
    if let Some(mut storage) = v.get("storage").cloned() {
        assert!(matches!(
            storage.get("measured_at"),
            Some(mentis_record::pyjson::Py::Float(_))
        ));
        storage.set("measured_at", mentis_record::pyjson::Py::Float(0.0));
        v.set("storage", storage);
    }
    v.dumps()
}

fn assert_parity(case_name: &str, mode: &str) {
    let brain: PathBuf = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("brain-overview-{case_name}-{}", std::process::id()))
        .join("brain");
    let _ = std::fs::remove_dir_all(brain.parent().unwrap());
    support::seed(&brain);
    side(&["seed", brain.to_str().unwrap(), mode]);

    // Open Rust reader first (which creates `.mentis.lock` — skipped by backup._skip on both sides).
    let ctx = context(&brain);

    let got_body = match ask_overview(&ctx, "measure=1") {
        Reply::Answer {
            status: 200,
            content_type: "application/json",
            body,
        } => String::from_utf8(body).unwrap(),
        other => panic!(
            "{case_name}: unexpected {other:?}; direct op: {}",
            direct_overview(&ctx, &brain)
        ),
    };
    let want: Value =
        serde_json::from_str(&side(&["ask", brain.to_str().unwrap(), "measure=1"])).unwrap();
    assert_eq!(want["status"].as_u64(), Some(200));
    let want_body = want["body"].as_str().unwrap();

    assert_eq!(
        normalize_timestamps(&got_body),
        normalize_timestamps(want_body),
        "{case_name}: overview payload differs from Python"
    );
    assert!(
        !got_body.contains("NEVER SHOW THIS ERASED POST") && !got_body.contains("Erased room"),
        "erased content leaked"
    );

    // Caching: second call without `measure=1` reuses `measured_at`; `measure=1` refreshes it.
    let v1: Value = serde_json::from_str(&got_body).unwrap();
    let m1 = v1["storage"]["measured_at"].as_f64().unwrap();
    let got_cached = match ask_overview(&ctx, "") {
        Reply::Answer {
            status: 200, body, ..
        } => String::from_utf8(body).unwrap(),
        other => panic!("cached call: {other:?}"),
    };
    let v2: Value = serde_json::from_str(&got_cached).unwrap();
    assert_eq!(v2["storage"]["measured_at"].as_f64().unwrap(), m1);

    // Add a new stray file; cached read does not see it, `?measure=1` does.
    std::fs::write(brain.join("artifacts").join("stray2.tmp"), b"more").unwrap();
    let got_still_cached = match ask_overview(&ctx, "") {
        Reply::Answer {
            status: 200, body, ..
        } => serde_json::from_slice::<Value>(&body).unwrap(),
        other => panic!("still cached: {other:?}"),
    };
    assert_eq!(
        got_still_cached["storage"]["files"]["stray"],
        v1["storage"]["files"]["stray"]
    );

    let got_remeasured = match ask_overview(&ctx, "measure=1") {
        Reply::Answer {
            status: 200, body, ..
        } => serde_json::from_slice::<Value>(&body).unwrap(),
        other => panic!("remeasured: {other:?}"),
    };
    assert_eq!(
        got_remeasured["storage"]["files"]["stray"]
            .as_u64()
            .unwrap(),
        v1["storage"]["files"]["stray"].as_u64().unwrap() + 1
    );
}

#[test]
fn brain_overview_matches_python_byte_for_byte() {
    assert!(BrainOverview::READS_ERASED);
    assert_parity("clean-sources", "clean");
    assert_parity("unavailable-source", "with-unavailable");
}

async fn send(address: SocketAddr, path: &str, headers: &str) -> (u16, Value) {
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream
        .write_all(
            format!(
                "GET {path} HTTP/1.1\r\nHost: mentis.example\r\n{headers}Connection: close\r\n\r\n"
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
    (
        status,
        serde_json::from_slice(&response[split + 4..]).unwrap_or(Value::Null),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fresh_brain_no_python_serves_manage_brain_overview_with_doors() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("brain-overview-front-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let root = dir.join("brain");
    mentis_record::Brain::create(&root).unwrap();
    let (_owner, _welcome) = mentis_install::initialize_new_brain(&root).unwrap();
    let dist = dir.join("dist");
    std::fs::create_dir_all(&dist).unwrap();
    std::fs::write(dist.join("index.html"), "<index>").unwrap();

    let token = "overview-front-owner-token";
    let digest: String = Sha256::digest(token.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    std::fs::write(
        dir.join("brain.owner-auth.json"),
        json!({"format": 1, "install": "overview", "passphrase": {},
               "sessions": [{"sha256": digest, "expires": 4_000_000_000_u64, "kind": "bearer"}]})
        .to_string(),
    )
    .unwrap();

    let reader = front::brain::open::<front::brain::Opener>(&root).unwrap();
    let running = front::start_with(
        Config {
            brain: root.clone(),
            workspace: dir.clone(),
            host: "127.0.0.1".into(),
            port: 0,
            upstream: "127.0.0.1:9".parse().unwrap(),
            dist,
            route_table: Some(
                support::repo_root().join("crates/mentis-server/route-table.no-python.json"),
            ),
            secret: "overview-front".into(),
            drain_limit: Duration::from_secs(2),
            mars: vec!["mars-not-started".into()],
            lanes: None,
            public_origin: Some("https://mentis.example".into()),
        },
        reader,
    )
    .await
    .unwrap();
    let address = running.address;
    let serving = tokio::spawn(running.serve());

    let signed = format!("X-Mentis-Client: 1\r\nAuthorization: Bearer {token}\r\n");

    // Door checks
    let (status, body) = send(address, "/api/brain/overview", "X-Mentis-Client: 1\r\n").await;
    assert_eq!(
        status, 401,
        "owner gate refuses unsigned /api/brain/overview: {body}"
    );
    let (status, body) = send(
        address,
        "/api/brain/overview",
        &format!("Authorization: Bearer {token}\r\n"),
    )
    .await;
    assert_eq!(status, 403, "missing client header refusal: {body}");
    let (status, body) = send(
        address,
        "/api/brain/overview",
        &format!("{signed}X-Mentis-Worker: fake-grant\r\n"),
    )
    .await;
    assert_eq!(status, 403);
    assert_eq!(
        body["error"].as_str(),
        Some("a worker grant authorises the four reads at /api/worker and nothing else; what only the owner does is listed by `orient` as owner_only")
    );

    // Manage Brain flow: overview + forced re-measure
    let (status, ov) = send(address, "/api/brain/overview", &signed).await;
    assert_eq!(status, 200, "overview answered natively: {ov}");
    assert_eq!(ov["counts"]["conversations"]["total"].as_u64(), Some(1));
    assert!(ov["storage"]["database"]["copy_bytes"].as_u64().unwrap() > 0);
    assert!(ov["portable"]["bytes"].as_u64().unwrap() > 0);
    assert!(ov["portable"]["why_not"].is_null());

    let (status, ov2) = send(address, "/api/brain/overview?measure=1", &signed).await;
    assert_eq!(status, 200);
    assert_eq!(ov2["counts"]["conversations"]["total"].as_u64(), Some(1));

    serving.abort();
}

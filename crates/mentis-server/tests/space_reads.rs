//! **Byte equality against Python for `/api/space` and `/api/space/said`**, plus a Python-free
//! end-to-end test over the real no-Python route table on a fresh `brain create`.

#[path = "../../mentis-rules/tests/support/mod.rs"]
mod support;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use mentis_ops::space::{Space, SpaceArgs};
use mentis_ops::window::Window;
use mentis_ops::{ReadClass, ReadRequest};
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
        .join("space_side.py");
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

fn ask_route(name: &str, ctx: &Context, path: &str, query: &str) -> Reply {
    let route = handlers::find(name).expect("route registered");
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

fn direct_space(ctx: &Context) -> String {
    format!(
        "{:?}",
        mentis_ops::run(
            &Space,
            &*ctx.record,
            ReadClass::Foreground,
            &ReadRequest {
                args: SpaceArgs {
                    material: false,
                    cap: 6000,
                },
                cursor: None,
                limit: None,
                deadline: Instant::now() + Duration::from_secs(20),
            },
        )
    )
}

#[test]
fn space_and_said_match_python_byte_for_byte() {
    let brain: PathBuf = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("space-reads-{}", std::process::id()))
        .join("brain");
    let _ = std::fs::remove_dir_all(brain.parent().unwrap());
    support::seed(&brain);
    let ids: Value = serde_json::from_str(&side(&["seed", brain.to_str().unwrap()])).unwrap();

    let id = |k: &str| ids[k].as_str().unwrap().to_owned();
    let cases: Vec<(&str, &str, String)> = vec![
        ("space", "/api/space", "".into()),
        ("space", "/api/space", "material=1".into()),
        ("space", "/api/space", "material=0".into()),
        ("space", "/api/space", "cap=0".into()),
        ("space", "/api/space", "cap=5".into()),
        ("space", "/api/space", "cap=12&material=1".into()),
        ("space", "/api/space", "cap=-10".into()),
        ("space", "/api/space", "cap=999999".into()),
        ("space", "/api/space", "cap=".into()),
        ("space", "/api/space", "cap=abc".into()),
        ("space-said", "/api/space/said", "".into()),
        ("space-said", "/api/space/said", "entry=".into()),
        (
            "space-said",
            "/api/space/said",
            "entry=ent-doesnotexist".into(),
        ),
        (
            "space-said",
            "/api/space/said",
            format!("entry={}", id("t_sent")),
        ),
        (
            "space-said",
            "/api/space/said",
            format!("entry={}", id("t_word")),
        ),
        (
            "space-said",
            "/api/space/said",
            format!("entry={}", id("t_hard")),
        ),
        (
            "space-said",
            "/api/space/said",
            format!("entry={}", id("t_edit")),
        ),
        (
            "space-said",
            "/api/space/said",
            format!("entry={}", id("t_del")),
        ),
        (
            "space-said",
            "/api/space/said",
            format!("entry={}", id("anc")),
        ),
        (
            "space-said",
            "/api/space/said",
            format!("entry={}", id("react")),
        ),
        (
            "space-said",
            "/api/space/said",
            format!("entry={}", id("other")),
        ),
        (
            "space-said",
            "/api/space/said",
            format!("entry={}", id("rule_v1")),
        ),
        (
            "space-said",
            "/api/space/said",
            format!("entry={}", id("rule_v2")),
        ),
        (
            "space-said",
            "/api/space/said",
            format!("entry={}", id("rule_del")),
        ),
        (
            "space-said",
            "/api/space/said",
            format!("entry={}", id("finding")),
        ),
        (
            "space-said",
            "/api/space/said",
            format!("entry={}", id("adm")),
        ),
        (
            "space-said",
            "/api/space/said",
            format!("entry={}", id("erased_conv")),
        ),
        (
            "space-said",
            "/api/space/said",
            format!("entry={}", id("erased_turn")),
        ),
        (
            "space-said",
            "/api/space/said",
            format!("entry={}", id("top")),
        ),
    ];

    let wire_req: Vec<(&str, &str)> = cases.iter().map(|(_, p, q)| (*p, q.as_str())).collect();
    let py_answers: Vec<Value> = serde_json::from_str(&side(&[
        "ask",
        brain.to_str().unwrap(),
        &serde_json::to_string(&wire_req).unwrap(),
    ]))
    .unwrap();

    let ctx = context(&brain);
    for ((route, path, query), want) in cases.iter().zip(py_answers.iter()) {
        let want_status = want["status"].as_u64().unwrap() as u16;
        let want_body = want["body"].as_str().unwrap();
        match ask_route(route, &ctx, path, query) {
            Reply::Answer {
                status,
                content_type: "application/json",
                body,
            } => {
                let got = String::from_utf8(body).unwrap();
                assert_eq!(status, want_status, "{path}?{query}");
                assert_eq!(got, want_body, "{path}?{query}");
                // Erased content must never re-materialise in any answer.
                assert!(
                    !got.contains("TOP SECRET NEVER RE-MATERIALISE")
                        && !got.contains("Ephemeral secret room"),
                    "erased content leaked in {path}?{query}"
                );
            }
            other => panic!(
                "{path}?{query}: unexpected {other:?}; default direct op: {}",
                direct_space(&ctx)
            ),
        }
    }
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
async fn fresh_brain_no_python_serves_3d_brain_flow_with_doors() {
    let dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("space-front-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let root = dir.join("brain");
    mentis_record::Brain::create(&root).unwrap();
    let (_owner, welcome) = mentis_install::initialize_new_brain(&root).unwrap();
    let dist = dir.join("dist");
    std::fs::create_dir_all(&dist).unwrap();
    std::fs::write(dist.join("index.html"), "<index>").unwrap();

    let token = "space-front-owner-token";
    let digest: String = Sha256::digest(token.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    std::fs::write(
        dir.join("brain.owner-auth.json"),
        json!({"format": 1, "install": "space", "passphrase": {},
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
            secret: "space-front".into(),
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

    // 1. Unauthenticated / missing client / worker grant refusals.
    let (status, body) = send(address, "/api/space", "X-Mentis-Client: 1\r\n").await;
    assert_eq!(
        status, 401,
        "owner gate refuses unsigned /api/space: {body}"
    );
    let (status, body) = send(
        address,
        "/api/space",
        &format!("Authorization: Bearer {token}\r\n"),
    )
    .await;
    assert_eq!(status, 403, "missing X-Mentis-Client refused: {body}");
    let (status, body) = send(
        address,
        "/api/space",
        &format!("{signed}X-Mentis-Worker: fake-grant\r\n"),
    )
    .await;
    assert_eq!(status, 403, "worker grant refused on /api/space");
    assert_eq!(
        body["error"].as_str(),
        Some("a worker grant authorises the four reads at /api/worker and nothing else; what only the owner does is listed by `orient` as owner_only")
    );

    // 2. Real Quiet 3D Brain flow: open 3D Brain (`/api/space`), toggle material (`/api/space?material=1`),
    //    and click the Welcome conversation node (`/api/space/said?entry=<welcome>`).
    let (status, space) = send(address, "/api/space", &signed).await;
    assert_eq!(status, 200, "space answered natively: {space}");
    assert!(
        space["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n["entry"] == welcome)
    );
    assert_eq!(space["conversations"][&welcome].as_str(), Some("Welcome"));
    assert_eq!(space["material"].as_bool(), Some(false));

    let (status, space_mat) = send(address, "/api/space?material=1", &signed).await;
    assert_eq!(status, 200);
    assert_eq!(space_mat["material"].as_bool(), Some(true));
    assert!(
        space_mat["layers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|l| l == "material")
    );

    let (status, said) = send(
        address,
        &format!("/api/space/said?entry={welcome}"),
        &signed,
    )
    .await;
    assert_eq!(status, 200, "space/said answered natively: {said}");
    assert_eq!(said["entry"].as_str(), Some(welcome.as_str()));
    assert_eq!(said["said"].as_str(), Some("Welcome"));
    assert_eq!(said["deleted"].as_bool(), Some(false));
    assert_eq!(said["edited"].as_bool(), Some(false));

    serving.abort();
}

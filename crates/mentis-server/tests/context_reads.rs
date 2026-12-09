//! **Byte equality against Python for `GET /api/context`**, plus a Python-free end-to-end test
//! over the real no-Python route table on a fresh `brain create`.

#[path = "../../mentis-rules/tests/support/mod.rs"]
mod support;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use mentis_ops::compose::{ContextPreview, ContextPreviewArgs};
use mentis_ops::overlay::{ActiveExecution, Overlay};
use mentis_ops::window::Window;
use mentis_ops::{OpError, ReadClass, ReadOp, ReadRequest};
use mentis_record::{Brain, BrainOpener, RecordReader};
use mentis_server::front::snapshot::Snapshots;
use mentis_server::front::{self, Config};
use mentis_server::handlers::{self, Ask, Context, Reply};
use mentis_server::mars::runs::Runs;
use mentis_server::pressure;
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
        .join("context_side.py");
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

fn ask_context(ctx: &Context, query: &str) -> Reply {
    let route = handlers::find("context").expect("context route registered");
    (route.answer)(
        ctx,
        &Ask {
            gone: Arc::new(AtomicBool::new(false)),
            method: "GET".to_owned(),
            path: "/api/context".to_owned(),
            query: query.to_owned(),
            headers: Vec::new(),
        },
    )
}

fn direct_context(ctx: &Context, conversation: &str) -> String {
    let live = ctx.snapshots.for_read();
    format!(
        "{:?}",
        mentis_ops::run(
            &ContextPreview,
            &*ctx.record,
            ReadClass::Foreground,
            &ReadRequest {
                args: ContextPreviewArgs {
                    conversation: Some(conversation.to_owned()),
                    participant: None,
                    persona: None,
                    topic: None,
                    behavioural: Vec::new(),
                    material: Vec::new(),
                    request: String::new(),
                    work: None,
                    recent: None,
                    corpus_id: ctx.record.corpus_id().to_owned(),
                    brain_root: ctx.brain.clone(),
                    overlay: live.overlay.clone(),
                },
                cursor: None,
                limit: None,
                deadline: Instant::now() + Duration::from_secs(20),
            },
        )
    )
}

#[test]
fn context_preview_matches_python_byte_for_byte() {
    assert!(ContextPreview::READS_ERASED);
    let brain: PathBuf = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("context-reads-{}", std::process::id()))
        .join("brain");
    let _ = std::fs::remove_dir_all(brain.parent().unwrap());
    support::seed(&brain);
    let ids: Value = serde_json::from_str(&side(&["seed", brain.to_str().unwrap()])).unwrap();
    let id = |k: &str| ids[k].as_str().unwrap().to_owned();

    let queries: Vec<String> = vec![
        // Brain scope variants
        "".into(),
        format!("participant={}", id("other_part")),
        format!("persona={}", id("persona")),
        format!(
            "persona={}&behavioural={}&behavioural={}&behavioural={}&behavioural=ent-unknown",
            id("persona"),
            id("carried_rule"),
            id("conflict_rule"),
            id("sup_v1")
        ),
        format!(
            "behavioural={}&material=inline+one&material=inline+two&request=Check+this",
            id("candidate_rule")
        ),
        "work=lithium+garnet+sintering+electrolyte+conductivity".into(),
        "recent=2".into(),
        "recent=0".into(),
        "recent=notanumber".into(),
        // Conversation scope variants
        format!("conversation={}", id("conv")),
        format!(
            "conversation={}&participant={}&persona={}",
            id("conv"),
            id("other_part"),
            id("persona")
        ),
        format!(
            "conversation={}&participant={}&topic={}",
            id("conv"),
            id("other_part"),
            id("top")
        ),
        format!(
            "conversation={}&participant={}&persona={}&behavioural={}&behavioural={}&material=extra&request=Do+review&work=garnet+sintering+conductivity&recent=2",
            id("conv"),
            id("other_part"),
            id("persona"),
            id("conflict_rule"),
            id("sup_v1")
        ),
        format!("conversation={}&recent=0", id("conv")),
        format!("conversation={}", id("erased_conv")),
        // Error parity (invalid topic, unknown conversation, unknown persona)
        format!("conversation={}&topic={}", id("conv"), id("other_top")),
        "conversation=ent-nosuchconv".into(),
        "persona=ent-nosuchpersona".into(),
    ];

    let py_answers: Vec<Value> = serde_json::from_str(&side(&[
        "ask",
        brain.to_str().unwrap(),
        &serde_json::to_string(&queries).unwrap(),
    ]))
    .unwrap();

    let ctx = context(&brain);
    for (query, want) in queries.iter().zip(py_answers.iter()) {
        let want_status = want["status"].as_u64().unwrap() as u16;
        let want_body = want["body"].as_str().unwrap();
        match ask_context(&ctx, query) {
            Reply::Answer {
                status,
                content_type: "application/json",
                body,
            } => {
                let got = String::from_utf8(body).unwrap();
                assert_eq!(status, want_status, "/api/context?{query}");
                assert_eq!(got, want_body, "/api/context?{query}");
                assert!(
                    !got.contains("ERASED SECRET CONTEXT TEXT")
                        && !got.contains("Secret erased room"),
                    "erased content leaked in /api/context?{query}"
                );
            }
            other => panic!(
                "/api/context?{query}: unexpected {other:?}; direct op: {}",
                direct_context(&ctx, query.strip_prefix("conversation=").unwrap_or(""))
            ),
        }
    }
}

/// What the disk has cost so far: the bytes this thread fetched from it, and the microseconds all
/// busy tasks on the machine stalled on IO at once. `None` where the kernel doesn't say.
fn disk_account() -> (Option<u64>, Option<u64>) {
    let number = |path: &str, line: &str, key: &str| {
        std::fs::read_to_string(path)
            .ok()?
            .lines()
            .find(|l| l.starts_with(line))?
            .split(key)
            .nth(1)?
            .split_whitespace()
            .next()?
            .parse()
            .ok()
    };
    (
        number("/proc/thread-self/io", "read_bytes:", "read_bytes:"),
        number("/proc/pressure/io", "full ", "total="),
    )
}

/// One attempt as the route makes one: a new foreground scope, with its own `READ_SCOPE_LIMIT`.
/// The statements it ran. What it took is printed either way, so a gate's log says why.
fn context_attempt(record: &dyn RecordReader, brain: &Path) -> Result<u32, OpError> {
    let (read_before, stalled_before) = disk_account();
    let started = Instant::now();
    let outcome = (|| {
        let mut scope = record.read_scope(ReadClass::Foreground)?;
        let marker = scope.position();
        let before = scope.statements();
        ContextPreview.read(
            &mut *scope,
            &ReadRequest {
                args: ContextPreviewArgs {
                    conversation: None,
                    participant: None,
                    persona: None,
                    topic: None,
                    behavioural: Vec::new(),
                    material: Vec::new(),
                    request: String::new(),
                    work: None,
                    recent: None,
                    corpus_id: record.corpus_id().to_owned(),
                    brain_root: brain.to_path_buf(),
                    overlay: Overlay::from_decoded_poll_for_server(
                        Some(Arc::new(Vec::<ActiveExecution>::new())),
                        None,
                        Some(marker),
                    ),
                },
                cursor: None,
                limit: None,
                deadline: Instant::now() + Duration::from_secs(20),
            },
        )?;
        Ok(scope.statements() - before)
    })();
    let took = started.elapsed().as_secs_f64();
    let (read_after, stalled_after) = disk_account();
    let since = |after: Option<u64>, before: Option<u64>, unit: u64| {
        after.zip(before).map_or("?".to_owned(), |(a, b)| {
            (a.saturating_sub(b) / unit).to_string()
        })
    };
    eprintln!(
        "/api/context attempt: {took:.2} s, {} KiB read from disk, {} ms of machine IO stall, {}",
        since(read_after, read_before, 1024),
        since(stalled_after, stalled_before, 1000),
        match &outcome {
            Ok(statements) => format!("{statements} statements"),
            Err(error) => format!("{error:?}"),
        }
    );
    outcome
}

fn brain_context_statement_count(brain: &Path) -> u32 {
    context_attempt(&Brain::open(brain).unwrap(), brain).expect("large Brain context read")
}

#[test]
fn brain_context_statement_count_is_independent_of_conversation_count() {
    let brain: PathBuf = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("context-scale-{}", std::process::id()))
        .join("brain");
    let _ = std::fs::remove_dir_all(brain.parent().unwrap());
    support::seed(&brain);
    side(&["seed", brain.to_str().unwrap()]);
    let small = brain_context_statement_count(&brain);

    side(&["grow", brain.to_str().unwrap(), "100"]);
    let large = brain_context_statement_count(&brain);
    assert_eq!(large, small, "statement count grew with Conversations");
    assert!(large <= ContextPreview::BUDGET.statements, "{large}");

    let want: Vec<Value> =
        serde_json::from_str(&side(&["ask", brain.to_str().unwrap(), "[\"\"]"])).unwrap();
    let ctx = context(&brain);
    let got = match ask_context(&ctx, "") {
        Reply::Answer {
            status: 200, body, ..
        } => String::from_utf8(body).unwrap(),
        other => panic!("large Brain context route: {other:?}"),
    };
    assert_eq!(got, want[0]["body"].as_str().unwrap());
}

#[test]
fn plan_brain_context_stays_within_statement_budget() {
    let Some(brain) = std::env::var_os("MENTIS_PLAN_BRAIN").map(PathBuf::from) else {
        return;
    };
    let record = Brain::open(&brain).unwrap();
    // The first read finds whatever the machine left in the page cache: after a gate's builds and
    // Brain copies, little of this Brain. It is asked for as the route asks (`handlers::r41::read`):
    // a read that runs out of its scope's time is tried again on a new scope, within the patience.
    let first = pressure::patiently(pressure::patience(), || context_attempt(&record, &brain))
        .expect("the plan Brain's context within the route's patience");
    // With its pages read, the whole read fits one scope with no second try.
    let warm = context_attempt(&record, &brain).expect("a warm read within one scope");
    eprintln!("plan Brain /api/context statements: {warm}");
    for statements in [first, warm] {
        assert!(
            statements <= ContextPreview::BUDGET.statements,
            "{statements} > {}",
            ContextPreview::BUDGET.statements
        );
    }
    match ask_context(&context(&brain), "") {
        Reply::Answer { status: 200, .. } => {}
        other => panic!("plan Brain context route: {other:?}"),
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
async fn fresh_brain_no_python_serves_context_preview_flow_with_doors() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("context-front-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let root = dir.join("brain");
    mentis_record::Brain::create(&root).unwrap();
    let (owner, welcome) = mentis_install::initialize_new_brain(&root).unwrap();
    let dist = dir.join("dist");
    std::fs::create_dir_all(&dist).unwrap();
    std::fs::write(dist.join("index.html"), "<index>").unwrap();

    let token = "context-front-owner-token";
    let digest: String = Sha256::digest(token.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    std::fs::write(
        dir.join("brain.owner-auth.json"),
        json!({"format": 1, "install": "context", "passphrase": {},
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
            secret: "context-front".into(),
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
    let (status, body) = send(address, "/api/context", "X-Mentis-Client: 1\r\n").await;
    assert_eq!(
        status, 401,
        "owner gate refuses unsigned /api/context: {body}"
    );
    let (status, body) = send(
        address,
        "/api/context",
        &format!("Authorization: Bearer {token}\r\n"),
    )
    .await;
    assert_eq!(status, 403, "missing client header refusal: {body}");
    let (status, body) = send(
        address,
        "/api/context",
        &format!("{signed}X-Mentis-Worker: fake-grant\r\n"),
    )
    .await;
    assert_eq!(status, 403);
    assert_eq!(
        body["error"].as_str(),
        Some("a worker grant authorises the four reads at /api/worker and nothing else; what only the owner does is listed by `orient` as owner_only")
    );

    // Brain-scope preview (Quiet ReceivePreview / WorkspaceItemLegs)
    let (status, brain_ctx) = send(address, "/api/context", &signed).await;
    assert_eq!(status, 200, "brain /api/context: {brain_ctx}");
    assert_eq!(brain_ctx["scope"].as_str(), Some("brain"));
    assert!(brain_ctx["payload_chars"].as_u64().unwrap() > 0);
    assert!(
        brain_ctx["components"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["source_kind"] == "brain-orientation")
    );

    // Conversation-scope preview (Quiet Composer "Use" + ReceivePreview)
    let (status, conv_ctx) = send(
        address,
        &format!("/api/context?conversation={welcome}&participant={owner}&work=hello+world"),
        &signed,
    )
    .await;
    assert_eq!(status, 200, "conv /api/context: {conv_ctx}");
    assert_eq!(conv_ctx["scope"].as_str(), Some("conversation"));
    assert_eq!(conv_ctx["work"].as_str(), Some("hello world"));
    assert!(
        conv_ctx["components"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["source_kind"] == "orientation" && c["source_id"] == welcome)
    );

    serving.abort();
}

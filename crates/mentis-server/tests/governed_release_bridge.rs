//! E-19: `initiate_release` as a real run sends it -- through the built `mentis-mcp` bridge, which
//! adds an `op_key` to every write -- into a real front, with the stub release tool. (Hand-posted
//! arguments are `governed_release_front.rs`; it missed that the bridge adds `op_key`.) Its own
//! test binary, so its process environment (the release tooling variables) is its own.
//!
//! The release tool is a fixture: this never touches TEST or DAY-TO-DAY and never runs the real
//! release tool.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use mentis_server::front::grants::{Grant, Identity};
use mentis_server::front::native_grants::NativeGrants;
use mentis_server::front::{self, Config};
use serde_json::{Value, json};
use tokio::net::TcpListener;

const TOOLING: [&str; 4] = [
    "MENTIS_RELEASE_PYTHON",
    "MENTIS_RELEASE_TOOL",
    "MENTIS_RELEASE_CONFIG",
    "MENTIS_RELEASE_LOGS",
];

/// The release tooling is read from this process's environment: one test at a time sets it.
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

struct Front {
    address: std::net::SocketAddr,
    grants: NativeGrants,
    brain: PathBuf,
    work: Value,
    _upstream: TcpListener,
    _reader: std::sync::Arc<dyn mentis_record::RecordReader>,
}

async fn start_front(scratch: &Path) -> Front {
    let brain = scratch.join("brain");
    mentis_record::Brain::create(&brain).unwrap();
    mentis_install::initialize_new_brain(&brain).unwrap();
    let seeded = Command::new(
        std::env::var_os("MENTIS_PARITY_PYTHON").expect("the fixture Python"),
    )
    .current_dir(repo_root())
    .env("PYTHONPATH", repo_root())
    .arg(repo_root().join("crates/mentis-server/tests/support/release_front_side.py"))
    .arg(&brain)
    .output()
    .unwrap();
    assert!(seeded.status.success(), "{}", String::from_utf8_lossy(&seeded.stderr));
    let work: Value = serde_json::from_slice(&seeded.stdout).unwrap();
    let dist = scratch.join("dist");
    std::fs::create_dir_all(&dist).unwrap();
    std::fs::write(dist.join("index.html"), "<index>").unwrap();
    // The render check as the other front tests take it (`persona_front`): a checkout has no
    // built UI, and nothing here depends on how a post renders.
    std::fs::write(
        dist.join("render-check.js"),
        "var MentisRenderCheck = {         extractPost: function () { return {objects: []} },         checkRendering: function () { return {blocks: 0, errors: 0, warnings: 0,                                                 problems: [], types: [], about: []} }};",
    )
    .unwrap();
    std::fs::write(
        scratch.join("brain.owner-auth.json"),
        r#"{"format":1,"mode":"trusted-local"}"#,
    )
    .unwrap();
    // Anything forwarded reaches this, which never answers: the governed op must never need Python.
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let reader = front::brain::open::<front::brain::Opener>(&brain).unwrap();
    let running = front::start_with(
        Config {
            brain: brain.clone(),
            workspace: scratch.to_path_buf(),
            host: "127.0.0.1".into(),
            port: 0,
            upstream: upstream.local_addr().unwrap(),
            dist,
            route_table: None,
            secret: "governed-release-bridge".into(),
            drain_limit: Duration::from_secs(2),
            mars: vec!["no-mars-here".into()],
            lanes: None,
            public_origin: None,
        },
        reader.clone(),
    )
    .await
    .unwrap();
    let address = running.address;
    let grants = running.native_grants();
    tokio::spawn(running.serve());
    Front {
        address,
        grants,
        brain,
        work,
        _upstream: upstream,
        _reader: reader,
    }
}

fn grant(front: &Front, execution: &str) -> String {
    let prepared = front
        .grants
        .prepare(Grant {
            corpus: front.brain.to_string_lossy().into_owned(),
            scope: "organising".into(),
            operations: Some(vec!["initiate_release".into()]),
            identity: Some(Identity {
                instance: Some(execution.into()),
                participant: Some(front.work["agent"].as_str().unwrap().into()),
                runtime: Some("release-test".into()),
                expectation: Some(front.work["expectation"].as_str().unwrap().into()),
                conversation: Some(front.work["conversation"].as_str().unwrap().into()),
                run: Some(front.work["run"].as_str().unwrap().into()),
                persona: None,
                host: None,
            }),
            delivered: Some(Vec::new()),
        })
        .unwrap();
    prepared.activate().unwrap();
    let token = prepared.token().to_string();
    prepared.keep();
    token
}

/// One whole session of the built bridge: its stdin is `calls` (after the MCP handshake), its
/// answers come back by id.
fn through_the_bridge(front: &Front, token: &str, calls: &[Value]) -> Vec<Value> {
    let mut lines = vec![
        json!({"jsonrpc": "2.0", "id": 0, "method": "initialize",
               "params": {"protocolVersion": "2024-11-05", "capabilities": {}}}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
    ];
    for (i, args) in calls.iter().enumerate() {
        lines.push(
            json!({"jsonrpc": "2.0", "id": i + 1, "method": "tools/call",
                          "params": {"name": "initiate_release", "arguments": args}}),
        );
    }
    let mut bridge = Command::new(env!("CARGO_BIN_EXE_mentis-mcp"))
        .args([
            "--record",
            &front.brain.to_string_lossy(),
            "--via",
            &format!("http://{}", front.address),
            "--capability",
            token,
            "--permits",
            "initiate_release",
            "--execution",
            "exe-bridge",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the built bridge starts");
    {
        let mut stdin = bridge.stdin.take().unwrap();
        for line in &lines {
            writeln!(stdin, "{line}").unwrap();
        }
    }
    let done = bridge.wait_with_output().unwrap();
    assert!(
        done.status.success(),
        "the bridge failed: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    let answers: Vec<Value> = String::from_utf8(done.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    (1..=calls.len())
        .map(|id| {
            answers
                .iter()
                .find(|answer| answer["id"] == id)
                .unwrap_or_else(|| panic!("no answer to call {id}: {answers:#?}"))["result"]
                .clone()
        })
        .collect()
}

fn text(result: &Value) -> String {
    result["content"][0]["text"].as_str().unwrap().to_string()
}

fn deploy_lines(scratch: &Path) -> Vec<Value> {
    std::fs::read_to_string(scratch.join("release-invocations.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_real_runs_bridge_reaches_initiate_release_and_one_key_starts_one_deploy() {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let scratch = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("governed-release-bridge-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).unwrap();
    let config = scratch.join("environments.json");
    std::fs::write(&config, "{}").unwrap();
    let python = std::env::var("MENTIS_PARITY_PYTHON").expect("the fixture Python");
    let stub = repo_root()
        .join("crates/mentis-server/tests/support/release_tool_stub.py")
        .canonicalize()
        .unwrap();
    let logs = scratch.join("governed-releases");
    unsafe {
        std::env::set_var("MENTIS_RUST_WRITES", "detached_report");
        std::env::set_var("MENTIS_DISPATCH", "rust");
        std::env::set_var("MENTIS_RELEASE_STUB_DIR", &scratch);
        std::env::set_var(TOOLING[0], &python);
        std::env::set_var(TOOLING[1], &stub);
        std::env::set_var(TOOLING[2], &config);
        std::env::set_var(TOOLING[3], &logs);
    }
    let front = start_front(&scratch).await;
    let token = grant(&front, "exe-bridge");

    let ready = json!({"release": "ready", "environment": "test", "wait_for_runs_s": 37});
    let slow = json!({"release": "slow-ready", "environment": "test", "wait_for_runs_s": 37});
    let mut keyed = ready.clone();
    keyed["op_key"] = json!("agent-key-1");
    let mut authorized = ready.clone();
    authorized["authorized_by"] = json!({"source": "owner-in-chat", "note": "go"});
    let calls = vec![slow, keyed.clone(), keyed.clone(), authorized];
    let results = {
        let token = token.clone();
        let front = &front;
        tokio::task::block_in_place(move || through_the_bridge(front, &token, &calls))
    };

    // 1. The bridge's own op_key (it adds one to every write) is accepted: the deploy starts.
    assert_ne!(results[0]["isError"], true, "{}", text(&results[0]));
    let first: Value = serde_json::from_str(&text(&results[0])).unwrap();
    assert_eq!(first["ok"], true, "{first}");
    // 2. The agent's own key: started once ...
    assert_ne!(results[1]["isError"], true, "{}", text(&results[1]));
    let second: Value = serde_json::from_str(&text(&results[1])).unwrap();
    assert_eq!(second["ok"], true, "{second}");
    assert_ne!(second.get("replayed"), Some(&json!(true)));
    // 3. ... and the same key again is its first answer, nothing started again.
    assert_ne!(results[2]["isError"], true, "{}", text(&results[2]));
    let again: Value = serde_json::from_str(&text(&results[2])).unwrap();
    assert_eq!(again["replayed"], true, "{again}");
    assert_eq!(again["pid"], second["pid"], "{again}");
    assert_eq!(again["log"], second["log"], "{again}");
    // 4. authorized_by is not taken: no words of a run stand for the Work's authority.
    assert_eq!(results[3]["isError"], true, "{}", text(&results[3]));
    assert!(
        text(&results[3])
            .contains("authorized only by the carried Work's initiate_release authority"),
        "{}",
        text(&results[3])
    );
    // The two keys are kept beside the deploy logs.
    let kept = std::fs::read_dir(logs.join("op-keys"))
        .unwrap()
        .filter(|entry| {
            entry
                .as_ref()
                .unwrap()
                .path()
                .extension()
                .and_then(|e| e.to_str())
                == Some("json")
        })
        .count();
    assert_eq!(kept, 2);

    // Exactly two preflights and two deploys reached the release tool (the stub writes its line
    // when it starts; the detached deploys start after their 202s).
    let deadline = Instant::now() + Duration::from_secs(30);
    while deploy_lines(&scratch).len() < 4 && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    let calls = deploy_lines(&scratch);
    let checks = calls
        .iter()
        .filter(|call| call["args"].to_string().contains("--check-only"))
        .count();
    assert_eq!((checks, calls.len() - checks), (2, 2), "{calls:#?}");
    std::fs::write(scratch.join("proceed"), "").unwrap();
    let marker = scratch.join("detached-finished.txt");
    let deadline = Instant::now() + Duration::from_secs(30);
    while !marker.is_file() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(marker.is_file(), "the stub deploys never finished");
    // Let both exit-triggered reports finish before this test drops the front's writer task.
    tokio::time::sleep(Duration::from_secs(1)).await;
}

/// The fixture environment for one test: its scratch folder (the stub's), the release tooling
/// pointed at the stub, a front. Returns (scratch, logs folder, front).
async fn fixture(name: &str) -> (PathBuf, PathBuf, Front) {
    let scratch = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("governed-release-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).unwrap();
    let config = scratch.join("environments.json");
    std::fs::write(&config, "{}").unwrap();
    let python = std::env::var("MENTIS_PARITY_PYTHON").expect("the fixture Python");
    let stub = repo_root()
        .join("crates/mentis-server/tests/support/release_tool_stub.py")
        .canonicalize()
        .unwrap();
    let logs = scratch.join("governed-releases");
    unsafe {
        std::env::set_var("MENTIS_RUST_WRITES", "");
        std::env::set_var("MENTIS_RELEASE_STUB_DIR", &scratch);
        std::env::set_var(TOOLING[0], &python);
        std::env::set_var(TOOLING[1], &stub);
        std::env::set_var(TOOLING[2], &config);
        std::env::set_var(TOOLING[3], &logs);
    }
    let front = start_front(&scratch).await;
    (scratch, logs, front)
}

/// rev2 N9 and E-20, through the built bridge.
///
/// N9: a 5xx answer to initiate_release (here: the release tool failed its check once) used to be
/// KEPT by the bridge and sent again by itself before the agent's next call -- where the check
/// now passed and the deploy started, its 202 never shown to the agent. Now it is sent once: the
/// agent sees the tool's own words, and the next call starts nothing of it.
///
/// E-20 (live on TEST): the run that called initiate_release waited to watch its deploy, and the
/// deploy waited for that very run until its wait ran out, twice. The answer (and the tool's
/// description) now say that the caller's own run holds the deploy, that it ends now, and how a
/// later run verifies; the default wait is long enough for that run to end.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_initiate_release_is_not_resent_and_the_answer_says_end_your_run() {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (scratch, logs, front) = fixture("once").await;
    let token = grant(&front, "exe-bridge");

    let broken = json!({"release": "tool-broken-once", "environment": "test"});
    let ready = json!({"release": "ready", "environment": "test"});
    let calls = vec![broken, ready];
    let results = {
        let token = token.clone();
        let front = &front;
        tokio::task::block_in_place(move || through_the_bridge(front, &token, &calls))
    };

    // N9 (1): the agent sees the real failure, in the tool's own words, and is told it is not
    // kept or resent -- not "KEPT BY THIS RUN'S MENTIS BRIDGE ... sent again".
    let failed = text(&results[0]);
    assert_eq!(results[0]["isError"], true, "{failed}");
    assert!(
        failed.contains("the stub release tool broke this once"),
        "{failed}"
    );
    assert!(
        failed.contains("is NOT kept and NOT sent again"),
        "{failed}"
    );
    assert!(
        !failed.contains("KEPT BY THIS RUN'S MENTIS BRIDGE"),
        "{failed}"
    );

    // E-20: the started deploy's answer says the caller's own run holds it, to end now, and how a
    // later run verifies; the default wait is the one for a run to end.
    assert_ne!(results[1]["isError"], true, "{}", text(&results[1]));
    let started: Value = serde_json::from_str(&text(&results[1])).unwrap();
    assert_eq!(started["ok"], true, "{started}");
    assert_eq!(started["wait_for_runs_s"], 900, "{started}");
    let holds = started["your_run_holds_it"].as_str().unwrap_or_default();
    assert!(
        holds.contains("YOUR OWN RUN HOLDS THIS DEPLOY"),
        "{started}"
    );
    assert!(holds.contains("this one included"), "{started}");
    let next = started["next"].as_str().unwrap_or_default();
    assert!(next.contains("End this run now"), "{started}");
    assert!(
        next.contains("Do not wait, sleep, or watch the log"),
        "{started}"
    );
    let later = started["verify_later"].as_str().unwrap_or_default();
    assert!(
        later.contains(started["log"].as_str().unwrap()),
        "{started}"
    );
    assert!(
        later.contains("coordinate_work action='bound'"),
        "{started}"
    );

    // ... and the tool's description, as every run's bridge lists it, says the same.
    let listed: Value = serde_json::from_str(
        &std::fs::read_to_string(repo_root().join("crates/mentis-mcp/tools.json")).unwrap(),
    )
    .unwrap();
    let tool = listed["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "initiate_release")
        .unwrap();
    let described = tool["description"].as_str().unwrap();
    assert!(
        described.contains("YOUR OWN RUN HOLDS THE DEPLOY"),
        "{described}"
    );
    assert!(described.contains("END YOUR RUN AT ONCE"), "{described}");
    assert!(described.contains("default 900"), "{described}");
    assert!(
        listed["not_resent"]
            .as_array()
            .unwrap()
            .contains(&json!("initiate_release")),
        "{listed:?}"
    );

    // N9 (2): the failed release was checked once and never started; the next call started only
    // its own deploy, with the default wait.
    let deadline = Instant::now() + Duration::from_secs(30);
    while deploy_lines(&scratch).len() < 3 && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(Duration::from_secs(2)).await;
    let calls = deploy_lines(&scratch);
    let of = |release: &str, check: bool| {
        calls
            .iter()
            .filter(|call| {
                let args: Vec<&str> = call["args"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(Value::as_str)
                    .collect();
                args.contains(&release) && args.contains(&"--check-only") == check
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(of("tool-broken-once", true).len(), 1, "{calls:#?}");
    assert_eq!(of("tool-broken-once", false).len(), 0, "{calls:#?}");
    assert_eq!(of("ready", true).len(), 1, "{calls:#?}");
    let deploys = of("ready", false);
    assert_eq!(deploys.len(), 1, "{calls:#?}");
    assert!(
        deploys[0]["args"]
            .to_string()
            .contains(r#""--wait-for-runs","900""#),
        "{calls:#?}"
    );
    // Nothing of the failed one is kept: a resend by the agent with its op_key checks again.
    let kept = std::fs::read_dir(logs.join("op-keys"))
        .map(|entries| entries.count())
        .unwrap_or(0);
    assert_eq!(kept, 1);

    std::fs::write(scratch.join("proceed"), "").unwrap();
    let marker = scratch.join("detached-finished.txt");
    let deadline = Instant::now() + Duration::from_secs(30);
    while !marker.is_file() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(marker.is_file(), "the stub deploy never finished");
}

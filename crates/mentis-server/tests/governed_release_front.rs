//! The governed TEST deploy through the real worker door. The release tool is a fixture: this
//! test never touches TEST or DAY-TO-DAY and never runs the real release tool.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use mentis_server::front::grants::{Grant, Identity};
use mentis_server::front::native_grants::NativeGrants;
use mentis_server::front::{self, Config};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const TOOLING: [&str; 4] = [
    "MENTIS_RELEASE_PYTHON",
    "MENTIS_RELEASE_TOOL",
    "MENTIS_RELEASE_CONFIG",
    "MENTIS_RELEASE_LOGS",
];
/// Set only in the helper processes the tree-kill and failed-start tests start (`helper_front`).
const HELPER: &str = "GOVERNED_RELEASE_HELPER_DIR";

/// The tests that set this process's environment (the release tooling variables) take turns:
/// cargo runs a file's tests in parallel threads of one process.
static PROCESS_ENV: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn scratch(name: &str) -> PathBuf {
    let scratch = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("governed-release-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).unwrap();
    scratch
}

/// The values a test environment's launcher would set, pointing at the stub release tool.
fn tooling(scratch: &Path) -> [(&'static str, PathBuf); 4] {
    let config = scratch.join("environments.json");
    std::fs::write(&config, "{}").unwrap();
    let python = std::env::var("MENTIS_PARITY_PYTHON").expect("the fixture Python");
    [
        (TOOLING[0], PathBuf::from(python)),
        (
            TOOLING[1],
            repo_root()
                .join("crates/mentis-server/tests/support/release_tool_stub.py")
                .canonicalize()
                .unwrap(),
        ),
        (TOOLING[2], config),
        (TOOLING[3], scratch.join("governed-releases")),
    ]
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
    tokio::time::timeout(Duration::from_secs(90), stream.read_to_end(&mut answer))
        .await
        .expect("the real door answers")
        .unwrap();
    let answer = String::from_utf8(answer).unwrap();
    let status = answer.split(' ').nth(1).unwrap().parse().unwrap();
    let body = answer.split_once("\r\n\r\n").unwrap().1;
    (status, serde_json::from_str(body).unwrap())
}

struct Front {
    address: std::net::SocketAddr,
    grants: NativeGrants,
    brain: PathBuf,
    work: Value,
    serving: tokio::task::JoinHandle<()>,
    upstream: TcpListener,
    _reader: std::sync::Arc<dyn mentis_record::RecordReader>,
}

/// A real front over a fresh fixture Brain. Anything forwarded reaches `upstream`, which never
/// answers: a governed op must never need Python.
async fn start_front(scratch: &Path) -> Front {
    let brain = scratch.join("brain");
    mentis_record::Brain::create(&brain).unwrap();
    mentis_install::initialize_new_brain(&brain).unwrap();
    let seeded = std::process::Command::new(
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
    let address = running.address;
    let grants = running.native_grants();
    let serving = tokio::spawn(running.serve());
    Front {
        address,
        grants,
        brain,
        work,
        serving,
        upstream,
        _reader: reader,
    }
}

fn grant(front: &Front, operations: Vec<String>, execution: &str) -> String {
    let governed = operations.iter().any(|op| op == "initiate_release");
    let prepared = front
        .grants
        .prepare(Grant {
            corpus: front.brain.to_string_lossy().into_owned(),
            scope: "organising".into(),
            operations: Some(operations),
            identity: Some(Identity {
                instance: Some(execution.into()),
                participant: governed.then(|| front.work["agent"].as_str().unwrap().into()),
                runtime: Some("release-test".into()),
                expectation: governed.then(|| front.work["expectation"].as_str().unwrap().into()),
                conversation: governed.then(|| front.work["conversation"].as_str().unwrap().into()),
                run: governed.then(|| front.work["run"].as_str().unwrap().into()),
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

/// Waits for the stub deploy's marker and returns its whole content.
async fn finished(top: &Path) -> String {
    let marker = top.join("detached-finished.txt");
    let deadline = Instant::now() + Duration::from_secs(30);
    while !marker.is_file() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    std::fs::read_to_string(&marker).unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn governed_release_is_test_only_refuses_in_words_and_detaches_through_the_real_door() {
    let _env = PROCESS_ENV
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let scratch = scratch("front");
    let tooling = tooling(&scratch);
    unsafe {
        std::env::set_var("MENTIS_RUST_WRITES", "detached_report");
        std::env::set_var("MENTIS_DISPATCH", "rust");
        std::env::set_var("MENTIS_RELEASE_STUB_DIR", &scratch);
        for var in TOOLING {
            std::env::remove_var(var);
        }
    }
    let front = start_front(&scratch).await;
    let denied = grant(&front, vec!["respond".into()], "exe-denied");
    let allowed = grant(&front, vec!["initiate_release".into()], "exe-allowed");

    let (status, body) = call(
        front.address,
        &denied,
        json!({"release":"ready", "environment":"test"}),
    )
    .await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(body["refusal"]["boundary"], "scope", "{body}");
    assert_eq!(body["refusal"]["op"], "initiate_release", "{body}");

    // A server whose launcher did not name the release tooling (anything but a test
    // environment's) refuses in words: no PATH Python, no tool in the serving release's folder.
    let (status, body) = call(
        front.address,
        &allowed,
        json!({"release":"ready", "environment":"test"}),
    )
    .await;
    assert_eq!(status, 503, "{body}");
    let words = body["error"].as_str().unwrap();
    assert!(
        words.contains("MENTIS_RELEASE_PYTHON is not set") && words.contains("Nothing was started"),
        "{words}"
    );
    assert!(!scratch.join("release-invocations.jsonl").exists());
    unsafe {
        for (var, value) in &tooling {
            std::env::set_var(var, value);
        }
    }

    for environment in ["production", "DAY-TO-DAY", "staging"] {
        let (status, body) = call(
            front.address,
            &allowed,
            json!({"release":"ready", "environment":environment}),
        )
        .await;
        assert_eq!(status, 403, "{environment}: {body}");
        assert!(
            body.to_string().contains("mechanical TEST"),
            "{environment}: {body}"
        );
    }
    for (args, why) in [
        (
            json!({"release":"ready", "environment":"test",
                   "qualification_override":"agent-supplied words"}),
            "not an initiate_release argument",
        ),
        (
            json!({"release":"--help", "environment":"test"}),
            "a letter or digit",
        ),
    ] {
        let (status, body) = call(front.address, &allowed, args).await;
        assert_eq!(status, 400, "{body}");
        assert!(body.to_string().contains(why), "{body}");
    }

    let (status, body) = call(
        front.address,
        &allowed,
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
        front.address,
        &allowed,
        json!({"release":"ready", "environment":"test", "wait_for_runs_s":37}),
    )
    .await;
    assert_eq!(status, 202, "{body}");
    assert_eq!(body["environment"], "test");
    let pid = body["pid"].as_u64().expect("the deploy's pid");
    let log = PathBuf::from(body["log"].as_str().unwrap());
    assert!(log.starts_with(scratch.join("governed-releases")), "{body}");

    std::fs::write(scratch.join("proceed"), "").unwrap();
    // (the pid is the started program's; a Windows virtual-environment python.exe is a
    // redirector whose interpreter has its own)
    assert!(pid > 0);
    assert!(
        finished(&scratch)
            .await
            .starts_with("detached release tool survived"),
        "the detached deploy did not finish"
    );
    let calls: Vec<Value> = std::fs::read_to_string(scratch.join("release-invocations.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let config = tooling[2].1.to_string_lossy().into_owned();
    // E-22: the run that initiated the deploy, as the door's grant names it (never anything the
    // run sent), rides into the checks and the deploy, so the deploy record names it
    let initiated = json!({
        "conversation": front.work["conversation"],
        "execution": "exe-allowed",
        "participant": front.work["agent"],
        "run": front.work["run"],
        "runtime": "release-test",
        "work": front.work["expectation"],
    })
    .to_string();
    let expected = |extra: &[&str]| {
        let mut args = vec![
            "--config",
            config.as_str(),
            "deploy",
            "test",
            "ready",
            "--wait-for-runs",
            "37",
            "--initiated-by",
            initiated.as_str(),
        ];
        args.extend_from_slice(extra);
        json!(args)
    };
    let ready: Vec<&Value> = calls
        .iter()
        .filter(|call| call["args"].to_string().contains("\"ready\""))
        .collect();
    assert_eq!(ready.len(), 2, "{calls:#?}");
    assert_eq!(ready[0]["args"], expected(&["--check-only"]), "{calls:#?}");
    assert_eq!(ready[1]["args"], expected(&[]), "{calls:#?}");
    let log = std::fs::read_to_string(&log).unwrap();
    assert!(log.contains("stub deploy finished"), "{log}");
    let deadline = Instant::now() + Duration::from_secs(10);
    let resumed = loop {
        let counted = std::process::Command::new(
            std::env::var_os("MENTIS_PARITY_PYTHON").expect("the fixture Python"),
        )
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .arg(repo_root().join("crates/mentis-server/tests/support/release_front_side.py"))
        .arg(&front.brain)
        .arg("count-resumed")
        .arg(front.work["expectation"].as_str().unwrap())
        .output()
        .unwrap();
        let count: i64 = String::from_utf8_lossy(&counted.stdout).trim().parse().unwrap();
        if count > 0 || Instant::now() >= deadline { break count; }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(resumed, 1, "the deploy completion resumes its waiting Work once");

    // No governed call was forwarded to the Python compatibility server. The mirror may have
    // made its own private grant-pull connection, so inspect everything the stand-in received.
    let mut upstream_requests = Vec::new();
    while let Ok(Ok((mut connection, _))) =
        tokio::time::timeout(Duration::from_millis(100), front.upstream.accept()).await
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
    front.serving.abort();
    drop(front);
    let _ = std::fs::remove_dir_all(scratch);
}

/// A starter failure happens after detached-armed is durable. The real door must spend that arm
/// with a failed report and claim the waiting Work's resumption before it returns the failure.
///
/// The starter failure is the debug-build seam `MENTIS_TEST_RELEASE_START_FAILURE`, set ONLY in
/// the environment of the helper process whose front answers here (`helper_front`): never in
/// this test process, so no other test in this binary (or a helper it starts) can see it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_supervisor_start_closes_the_arm_and_resumes_the_waiting_work() {
    let scratch = scratch("failed-start");
    let (mut helper, ready) =
        helper(&scratch, &[(START_FAILURE, "1")], "the failed-start helper front").await;
    let (status, body) = call(
        ready["address"].as_str().unwrap().parse().unwrap(),
        ready["token"].as_str().unwrap(),
        json!({"release":"ready", "environment":"test", "op_key":"failed-start"}),
    )
    .await;
    assert_eq!(status, 503, "{body}");
    assert!(
        body["error"]
            .as_str()
            .is_some_and(|words| words.contains("waiting Work was told and resumed")),
        "{body}"
    );
    let state = std::process::Command::new(
        std::env::var_os("MENTIS_PARITY_PYTHON").expect("the fixture Python"),
    )
    .current_dir(repo_root())
    .env("PYTHONPATH", repo_root())
    .arg(repo_root().join("crates/mentis-server/tests/support/release_front_side.py"))
    .arg(ready["brain"].as_str().unwrap())
    .arg("failure-state")
    .arg(ready["expectation"].as_str().unwrap())
    .output()
    .unwrap();
    assert!(
        state.status.success(),
        "{}",
        String::from_utf8_lossy(&state.stderr)
    );
    let state: Value = serde_json::from_slice(&state.stdout).unwrap();
    assert_eq!(state["armed"], 1, "{state}");
    assert_eq!(state["reported_failed"], 1, "{state}");
    assert_eq!(state["resumed"], 1, "{state}");
    let _ = helper.kill();
    let _ = helper.wait();
    let _ = std::fs::remove_dir_all(scratch);
}

/// Demonstration E: integration and the release build through the same governed operation and
/// the real door: integrate is waited for and answers with the tool's outcome (a refusal in the
/// tool's words, nothing kept for the key); build passes the tool's checks-only preflight, then
/// starts detached. Both carry the initiating run.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn integrate_and_build_are_started_through_the_real_door_with_the_tools_answers() {
    let _env = PROCESS_ENV
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let scratch = scratch("actions");
    let tooling = tooling(&scratch);
    unsafe {
        std::env::set_var("MENTIS_RUST_WRITES", "");
        std::env::set_var("MENTIS_RELEASE_STUB_DIR", &scratch);
        for (var, value) in &tooling {
            std::env::set_var(var, value);
        }
    }
    let front = start_front(&scratch).await;
    let denied = grant(&front, vec!["respond".into()], "exe-denied");
    let allowed = grant(&front, vec!["initiate_release".into()], "exe-allowed");

    let (status, body) = call(
        front.address,
        &denied,
        json!({"action": "integrate", "environment": "test", "commit": "3b6ee60c"}),
    )
    .await;
    assert_eq!(status, 403, "{body}");

    let (status, body) = call(
        front.address,
        &allowed,
        json!({"action": "integrate", "environment": "test", "commit": "3b6ee60c", "op_key": "k-int"}),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["result"], "integrated", "{body}");
    assert_eq!(body["action"], "integrate");
    assert!(
        PathBuf::from(body["log"].as_str().unwrap()).starts_with(scratch.join("governed-releases"))
    );
    // a resend of the key answers the same, and nothing runs again
    let (status, again) = call(
        front.address,
        &allowed,
        json!({"action": "integrate", "environment": "test", "commit": "3b6ee60c", "op_key": "k-int"}),
    )
    .await;
    assert_eq!(status, 202, "{again}");
    assert_eq!(again["replayed"], true);

    let (status, body) = call(
        front.address,
        &allowed,
        json!({"action": "integrate", "environment": "test", "commit": "badbadb", "op_key": "k-bad"}),
    )
    .await;
    assert_eq!(status, 409, "{body}");
    assert_eq!(body["refusal"]["boundary"], "integration-gate");
    assert!(
        body["error"]
            .as_str()
            .unwrap()
            .contains("has no current ACCEPT"),
        "{body}"
    );

    let (status, body) = call(
        front.address,
        &allowed,
        json!({"action": "build", "environment": "test", "commit": "3b6ee60c",
               "qualification_jobs": ["opr-gate-1"]}),
    )
    .await;
    assert_eq!(status, 202, "{body}");
    assert_eq!(body["action"], "build");
    assert_eq!(body["commit"], "3b6ee60c");
    let marker = scratch.join("build-finished.txt");
    let deadline = Instant::now() + Duration::from_secs(30);
    while !marker.is_file() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(marker.is_file(), "the detached build never ran");

    let calls: Vec<Value> = std::fs::read_to_string(scratch.join("release-invocations.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let config = tooling[2].1.to_string_lossy().into_owned();
    let initiated = json!({
        "conversation": front.work["conversation"],
        "execution": "exe-allowed",
        "participant": front.work["agent"],
        "run": front.work["run"],
        "runtime": "release-test",
        "work": front.work["expectation"],
    })
    .to_string();
    let integrate: Vec<&Value> = calls
        .iter()
        .filter(|call| call["args"][2] == "integrate-test")
        .collect();
    assert_eq!(integrate.len(), 2, "the replay ran nothing: {calls:#?}");
    assert_eq!(
        integrate[0]["args"],
        json!([
            "--config",
            config,
            "integrate-test",
            "--commit",
            "3b6ee60c",
            "--initiated-by",
            initiated
        ])
    );
    let build: Vec<&Value> = calls
        .iter()
        .filter(|call| call["args"][2] == "release-test")
        .collect();
    let expected = json!([
        "--config",
        config,
        "release-test",
        "--commit",
        "3b6ee60c",
        "--qualification-job",
        "opr-gate-1",
        "--initiated-by",
        initiated
    ]);
    assert_eq!(build.len(), 2, "{calls:#?}");
    let mut checks = expected.as_array().unwrap().clone();
    checks.push(json!("--check-only"));
    assert_eq!(build[0]["args"], Value::Array(checks));
    assert_eq!(build[1]["args"], expected);
    front.serving.abort();
    drop(front);
    let _ = std::fs::remove_dir_all(scratch);
}

/// rev2 F2: the deploy stops the very front that started it, and the release tool's stop may end
/// in a kill of the front's whole process tree. The deploy must not be in that tree.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_deploy_survives_a_kill_of_the_whole_tree_of_the_front_that_started_it() {
    let scratch = scratch("tree-kill");
    let (mut helper, ready) = helper(&scratch, &[], "the tree-kill helper front").await;
    let (status, body) = call(
        ready["address"].as_str().unwrap().parse().unwrap(),
        ready["token"].as_str().unwrap(),
        json!({"release":"ready", "environment":"test", "wait_for_runs_s":0}),
    )
    .await;
    assert_eq!(status, 202, "{body}");
    let pid = body["pid"].as_u64().unwrap();

    // What `stop_env` falls back to: the whole tree of the front, by force.
    #[cfg(windows)]
    let killed = std::process::Command::new("taskkill")
        .args(["/PID", &helper.id().to_string(), "/T", "/F"])
        .output()
        .unwrap();
    #[cfg(unix)]
    let killed = std::process::Command::new("kill")
        .args(["-KILL", "--", &format!("-{}", helper.id())])
        .output()
        .unwrap();
    assert!(killed.status.success(), "{killed:?}");
    let gone = helper.wait().unwrap();
    assert!(!gone.success(), "the helper front was killed: {gone:?}");

    std::fs::write(scratch.join("proceed"), "").unwrap();
    assert!(pid > 0);
    assert!(
        finished(&scratch)
            .await
            .starts_with("detached release tool survived"),
        "the deploy died with the front's process tree"
    );
    let _ = std::fs::remove_dir_all(scratch);
}

/// The debug-build seam that makes the release supervisor's starter fail (`front::release`). It
/// is only ever set on a helper process's own environment (`helper`).
const START_FAILURE: &str = "MENTIS_TEST_RELEASE_START_FAILURE";

/// Start `helper_front` in a separate process with the release tooling and `extra` in ITS
/// environment only (the seam is removed unless `extra` names it), and wait for its front.
async fn helper(
    scratch: &Path,
    extra: &[(&str, &str)],
    what: &str,
) -> (std::process::Child, Value) {
    let mut helper = std::process::Command::new(std::env::current_exe().unwrap());
    helper
        .args(["helper_front", "--exact", "--ignored", "--nocapture"])
        .env(HELPER, scratch)
        .env("MENTIS_RELEASE_STUB_DIR", scratch)
        .env("MENTIS_RUST_WRITES", "detached_report")
        .env("MENTIS_DISPATCH", "rust")
        .env_remove(START_FAILURE)
        .stdin(std::process::Stdio::null());
    for (var, value) in tooling(scratch) {
        helper.env(var, value);
    }
    for (var, value) in extra {
        helper.env(var, value);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        helper.process_group(0);
    }
    let mut helper = helper.spawn().unwrap();
    let ready = scratch.join("front.json");
    let deadline = Instant::now() + Duration::from_secs(120);
    while !ready.is_file() {
        assert!(Instant::now() < deadline, "{what} never started");
        assert!(helper.try_wait().unwrap().is_none(), "{what} exited");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let ready: Value = serde_json::from_str(&std::fs::read_to_string(ready).unwrap()).unwrap();
    (helper, ready)
}

/// Not a test of its own: the front that `the_deploy_survives_...` and the failed-start test
/// start in a separate process. Without its environment it does nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "run only as the helper process of the tree-kill and failed-start tests"]
async fn helper_front() {
    let Some(scratch) = std::env::var_os(HELPER).map(PathBuf::from) else {
        return;
    };
    let front = start_front(&scratch).await;
    let token = grant(&front, vec!["initiate_release".into()], "exe-tree-kill");
    let partial = scratch.join("front.partial");
    std::fs::write(
        &partial,
        json!({"address": front.address.to_string(), "token": token,
               "brain": front.brain.to_string_lossy(),
               "expectation": front.work["expectation"]}).to_string(),
    )
    .unwrap();
    std::fs::rename(partial, scratch.join("front.json")).unwrap();
    tokio::time::sleep(Duration::from_secs(300)).await;
}

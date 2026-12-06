//! `GET /api/execution` (the composer's runtime/model picker) without Python.
//!
//! 1. The native answer is Python's, byte for byte, for the same MARS catalogue
//!    (`support/execution_side.py`: the real `_routes` over the real `MentisService` and
//!    `FakeExecution`): runtimes with and without models, the plain and catalogue model lists
//!    merged, a local runtime's per-model facts, the capability contract's execution modes (declared,
//!    undeclared, unknown states, unavailable runtimes) and a held capacity report that exhausts one.
//! 2. A Brain made as `mentis brain create` makes it, the no-Python route table, and a MARS stand-in:
//!    the composer reads the picker through the front, the catalogue is held as Python holds it,
//!    `/api/capacity`'s reading is laid over the contracts, and the route keeps its door.
//!
//! Object key order: MARS's JSON reaches the front sorted (the link holds `serde_json` maps), so the
//! scenarios word MARS's objects (`lacks`) in sorted order, as MARS sends them.

use std::io::Write;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use mentis_record::{Brain, pyjson::{self, Py}};
use mentis_server::front::{self, Config};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn python() -> PathBuf {
    std::env::var_os("MENTIS_PARITY_PYTHON")
        .map(PathBuf::from)
        .expect("MENTIS_PARITY_PYTHON names the oracle")
}

fn epoch() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
}

fn oracle(asked: &Value) -> Vec<String> {
    let mut child = Command::new(python())
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .arg(repo_root().join("crates/mentis-server/tests/support/execution_side.py"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(asked.to_string().as_bytes())
        .unwrap();
    let done = child.wait_with_output().unwrap();
    assert!(
        done.status.success(),
        "execution oracle: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    let out = String::from_utf8_lossy(&done.stdout);
    let last = out.lines().rev().find(|line| line.starts_with('{')).unwrap();
    pyjson::loads(last)
        .unwrap()
        .get("answers")
        .and_then(Py::as_list)
        .unwrap()
        .iter()
        .map(|answer| answer.as_str().unwrap().to_owned())
        .collect()
}

fn modes(sandboxed: &str, host: &str) -> Value {
    json!({"default": "sandboxed", "modes": {
        "sandboxed": {"state": sandboxed, "mechanism": "workspace-write",
                      "permission_enforcement": "runtime-reviewer"},
        "unrestricted-host": {"state": host, "mechanism": "full-access"},
        "container": {"state": "unsupported", "why": "no container yet"}}})
}

fn scenarios(now: f64, workspace: &str) -> Vec<Value> {
    let later = (now as i64) + 3 * 3600 + 1800;
    let claude = json!({
        "id": "claude", "kind": "acp", "installed": true, "available": true, "version": "2.1.3",
        "supports": {"mcp": ["stdio"], "cancel": "cooperative"},
        "efforts": ["low", "high", 3],
        "capabilities": ["build_ui", "drive_browser", "not-a-capability"],
        "lacks": {"drive_browser": "", "write_unattended": "measured absent on Windows"},
        "models": [
            {"id": "opus", "name": "Opus", "aliases": ["best"], "catalogue": "aliases"},
            "sonnet",
            {"id": "", "name": "nameless"},
            {"name": "no id"}],
        "modelCatalogue": {"complete": false, "why": "only aliases are listed", "source": "acp",
                           "models": [
                               {"id": "opus", "displayName": "never shown", "contextWindow": 200000},
                               {"id": "fable", "displayName": "Fable", "efforts": ["max"],
                                "defaultEffort": "max", "contextWindow": 1000000,
                                "locality": "hosted", "presence": "installed",
                                "capabilities": {"tools": "supported"},
                                "status": "preview", "statusWhy": "new"},
                               {"id": "haiku"}]},
        "modelNames": {"sonnet": "Sonnet", "haiku": ""},
        "modelProviders": {"fable": "anthropic"},
        "modelsFrom": "agent model option",
        "contract": {"version": 2, "availability": {"state": "supported"},
                     "execution_modes": modes("supported", "supported")}
    });
    let codex = json!({
        "id": "codex", "kind": "acp", "available": true, "version": "",
        "supports": {"mcp": "stdio,http"}, "models": [{"id": "gpt-5"}], "efforts": [],
        "contract": {"execution_modes": modes("supported", "unverified")}
    });
    let signed_out = json!({
        "id": "antigravity", "kind": "acp", "available": false, "reason": "signed out",
        "models": ["argon"],
        "contract": {"execution_modes": modes("supported", "supported")}
    });
    let held_out = json!({
        "id": "kimi", "available": true, "lacks": ["delegation", "resume"],
        "modelCatalogue": {"why": "its catalogue did not answer"},
        "contract": {"availability": {"state": "temporarily-unavailable"},
                     "execution_modes": {"default": null, "modes": {
                         "sandboxed": {"state": "supported"},
                         "unrestricted-host": {"state": "something new", "why": "?"},
                         "container": {"state": "not-yet-verified"}}}}
    });
    let local = json!({
        "id": "local", "kind": "local", "available": true, "version": "0.9",
        "models": [{"id": "qwen3:8b", "name": "Qwen"}], "efforts": ["auto"],
        "modelCatalogue": {"source": "ollama", "models": [
            {"id": "qwen3:8b", "locality": "local", "presence": "loaded", "efforts": [],
             "defaultEffort": null, "contextWindow": 32768, "capabilities": {"tools": "maybe"}},
            {"id": "llama3", "locality": "", "presence": "downloading"}]},
        "contract": {"execution_modes": {"modes": "not an object"}}
    });
    let gemini = json!({"id": "gemini", "available": true, "modelCatalogue": {}});
    vec![
        json!({"backends": [claude, codex, signed_out, held_out, local, gemini],
               "capacity": {}, "hold_capacity": false, "workspace": workspace}),
        // The same catalogue, with a capacity report held that exhausts codex and leaves claude.
        json!({"backends": [scenarios_codex_only(), json!({"id": "claude", "available": true,
                   "contract": {"execution_modes": modes("supported", "supported")}})],
               "capacity": {
                   "codex": {"plan": "pro", "observedAt": now - 5.0, "windows": [
                       {"label": "five_hour", "usedFraction": 1.0, "windowSeconds": 18000,
                        "resetsAt": later}]},
                   "claude": {"windows": [{"label": "five_hour", "usedFraction": 0.5,
                                           "resetsAt": later}]}},
               "hold_capacity": true, "workspace": workspace}),
        // A report not held is never asked for: nothing is laid over.
        json!({"backends": [scenarios_codex_only()],
               "capacity": {"codex": {"windows": [{"label": "five_hour", "usedFraction": 1.0,
                                                   "resetsAt": later}]}},
               "hold_capacity": false, "workspace": workspace}),
        // No runtime at all.
        json!({"backends": [], "capacity": {}, "hold_capacity": false, "workspace": workspace}),
    ]
}

fn scenarios_codex_only() -> Value {
    json!({"id": "codex", "kind": "acp", "available": true, "models": ["gpt-5"],
           "contract": {"execution_modes": modes("supported", "supported")}})
}

#[test]
fn the_native_picker_is_what_python_answers_for_the_same_catalogue() {
    let workspace = std::fs::canonicalize(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let workspace = workspace.to_string_lossy().into_owned();
    let now = epoch();
    let asked = scenarios(now, &workspace);
    let python = oracle(&Value::Array(asked.clone()));
    assert_eq!(python.len(), asked.len());
    for (number, (one, expected)) in asked.iter().zip(&python).enumerate() {
        let capacity = one["hold_capacity"]
            .as_bool()
            .unwrap()
            .then_some(&one["capacity"]);
        let native = mentis_server::mars::runtime_catalogue::execution(
            one["backends"].as_array().unwrap(),
            capacity,
            &workspace,
            epoch(),
        )
        .dumps();
        assert_eq!(&native, expected, "scenario {number}");
    }
    // What the scenarios reach, so a change in the seed cannot make them say nothing.
    assert!(python[0].contains("\"models_why_not\": \"Unsupported: gemini does not support list_models (MARS lists no models for this backend)\""), "{}", python[0]);
    assert!(python[0].contains("\"temporarily-unavailable\""), "{}", python[0]);
    assert!(python[1].contains("five_hour"), "{}", python[1]);
    assert!(!python[2].contains("temporarily-unavailable"), "{}", python[2]);
}

fn trusted_local(root: &Path) -> PathBuf {
    let credential = root.parent().unwrap().join(format!(
        "{}.owner-auth.json",
        root.file_name().unwrap().to_string_lossy()
    ));
    std::fs::write(
        &credential,
        r#"{"format":1,"install":"native","mode":"trusted-local","sessions":[]}"#,
    )
    .unwrap();
    credential
}

async fn get(address: SocketAddr, target: &str, headers: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream
        .write_all(
            format!("GET {target} HTTP/1.1\r\nHost: {address}\r\n{headers}Connection: close\r\n\r\n")
                .as_bytes(),
        )
        .await
        .unwrap();
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).await.unwrap();
    let answer = String::from_utf8(answer).unwrap();
    let status = answer.split(' ').nth(1).unwrap().parse().unwrap();
    (status, answer.split_once("\r\n\r\n").unwrap().1.to_owned())
}

/// The composer's picker on a fresh Brain, with Python nowhere: the front reads its own MARS.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_brain_made_without_python_shows_the_composer_what_mars_can_run() {
    let dir = std::fs::canonicalize(env!("CARGO_TARGET_TMPDIR"))
        .unwrap()
        .join(format!("execution-read-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let root = dir.join("brain");
    // what `mentis brain create` does
    Brain::create(&root).unwrap();
    let (owner, _) = mentis_install::initialize_new_brain(&root).unwrap();
    let credential = trusted_local(&root);
    let dist = dir.join("dist");
    std::fs::create_dir_all(&dist).unwrap();
    let workspace = dir.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();

    let now = epoch();
    let later = (now as i64) + 3 * 3600 + 1800;
    let codex = scenarios_codex_only();
    let signed_out = json!({"id": "antigravity", "available": false, "reason": "signed out"});
    let first = json!({"backends": [codex.clone(), signed_out.clone()], "capacity": {
        "codex": {"windows": [{"label": "five_hour", "usedFraction": 1.0, "resetsAt": later}]}}});
    let catalogue = dir.join("catalogue.json");
    std::fs::write(&catalogue, first.to_string()).unwrap();
    // SAFETY: set before the front starts MARS, and read only by that child process.
    unsafe {
        std::env::set_var("MENTIS_STAND_IN_CATALOGUE", &catalogue);
    }
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let reader = front::brain::open::<front::brain::Opener>(&root).unwrap();
    let running = front::start_with(
        Config {
            brain: root.clone(),
            workspace: workspace.clone(),
            host: "127.0.0.1".into(),
            port: 0,
            upstream: upstream.local_addr().unwrap(),
            dist,
            route_table: Some(repo_root().join("crates/mentis-server/route-table.no-python.json")),
            secret: "execution-read-test".into(),
            drain_limit: Duration::from_secs(2),
            mars: vec![
                python().to_string_lossy().into_owned(),
                repo_root()
                    .join("tests/fakes/mars_catalogue_stand_in.py")
                    .to_string_lossy()
                    .into_owned(),
            ],
            lanes: None,
            public_origin: None,
        },
        reader,
    )
    .await
    .unwrap();
    let address = running.address;
    let serving = tokio::spawn(running.serve());
    // Nothing is behind the front: what reaches "Python" is accepted and dropped.
    if let Ok(Ok((mirror, _))) =
        tokio::time::timeout(Duration::from_secs(1), upstream.accept()).await
    {
        drop(mirror);
    }
    let workspace_text = workspace.to_string_lossy().into_owned();

    // The composer mounts: nothing held yet, so this read waits for MARS once.
    let (status, body) = get(address, "/api/execution", "X-Mentis-Client: 1\r\n").await;
    assert_eq!(status, 200, "{body}");
    let expected = mentis_server::mars::runtime_catalogue::execution(
        &[codex.clone(), signed_out.clone()],
        None,
        &workspace_text,
        epoch(),
    )
    .dumps();
    assert_eq!(body, expected);
    let shown: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(shown["workspace"], json!(workspace_text));
    assert_eq!(shown["runtimes"][0]["models"][0]["slug"], json!("gpt-5"));
    assert_eq!(shown["unrestricted_host_notice"]["id"], json!("unrestricted-host/v1"));

    // The runtime-default chooser's list: every runtime MARS lists, available or not, by name.
    let who = format!("/api/who/{owner}");
    let (status, said) = get(address, &who, "X-Mentis-Client: 1\r\n").await;
    assert_eq!(status, 200, "{said}");
    let said: Value = serde_json::from_str(&said).unwrap();
    assert_eq!(said["runtimes_known"], json!(["antigravity", "codex"]), "{said}");
    let (status, _) = get(address, &who, "").await;
    assert_eq!(status, 403);

    // MARS changes its catalogue; the held one is given at once (not yet 45 s old).
    let second = json!({"backends": [codex.clone(), signed_out, {"id": "claude", "available": true}],
                        "capacity": first["capacity"].clone()});
    std::fs::write(&catalogue, second.to_string()).unwrap();
    let (_, again) = get(address, "/api/execution", "X-Mentis-Client: 1\r\n").await;
    assert_eq!(again, body, "the held catalogue");

    // Once a page has read capacity, the exhausted runtime's supported modes say so.
    // The capacity read never waits for MARS: it starts the probe, whose report is held when it ends.
    let waiting = std::time::Instant::now();
    let laid = loop {
        let (status, capacity) = get(address, "/api/capacity", "X-Mentis-Client: 1\r\n").await;
        assert_eq!(status, 200, "{capacity}");
        let (_, laid) = get(address, "/api/execution", "X-Mentis-Client: 1\r\n").await;
        let laid: Value = serde_json::from_str(&laid).unwrap();
        let state = &laid["runtimes"][0]["execution_modes"]["modes"]["sandboxed"]["state"];
        if *state == json!("temporarily-unavailable") || waiting.elapsed() > Duration::from_secs(20) {
            break laid;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let sandboxed = &laid["runtimes"][0]["execution_modes"]["modes"]["sandboxed"];
    assert_eq!(sandboxed["state"], json!("temporarily-unavailable"), "{laid}");
    assert!(sandboxed["why"].as_str().unwrap().contains("five_hour"), "{laid}");

    // The route keeps Python's door: no client header, or a worker's grant, is refused.
    let (status, _) = get(address, "/api/execution", "").await;
    assert_eq!(status, 403);
    let (status, _) = get(
        address,
        "/api/execution",
        "X-Mentis-Client: 1\r\nX-Mentis-Worker: a-worker-grant\r\n",
    )
    .await;
    assert_eq!(status, 403);
    serving.abort();
    let _ = std::fs::remove_file(credential);
    let _ = std::fs::remove_dir_all(&dir);
}

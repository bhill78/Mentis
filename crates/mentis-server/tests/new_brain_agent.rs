//! A new Brain takes an agent with no Python (m7offline2 finding 1): the Brain `mentis brain
//! create` makes, served by the Python-free route table with the owner signed in, adds an agent
//! Participant and is asked something, and native dispatch runs it to a returned result. Nothing
//! Python writes or reads the Brain; the interpreter here only plays the runtime behind MARS.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use std::{fs, io::Write};

use mentis_record::{Flow, Param, ReadClass, RecordReader};
use mentis_server::front::{self, Config};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const TOKEN: &str = "new-brain-agent-owner-token";

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn interpreter() -> String {
    std::env::var("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON plays the runtime")
}

async fn send(
    address: std::net::SocketAddr,
    method: &str,
    path: &str,
    body: Option<&Value>,
) -> (u16, Value) {
    send_with_grant(address, method, path, body, None).await
}

async fn send_with_grant(
    address: std::net::SocketAddr,
    method: &str,
    path: &str,
    body: Option<&Value>,
    grant: Option<&str>,
) -> (u16, Value) {
    let body = body.map(Value::to_string).unwrap_or_default();
    let framing = if method == "GET" {
        String::new()
    } else {
        format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        )
    };
    let grant = grant.map_or(String::new(), |token| {
        format!("X-Mentis-Worker: {token}\r\n")
    });
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream
        .write_all(
            format!(
                "{method} {path} HTTP/1.1\r\nHost: {address}\r\nX-Mentis-Client: 1\r\n\
                 Authorization: Bearer {TOKEN}\r\n{grant}{framing}Connection: close\r\n\r\n{body}"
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

/// Every act of the request and of its runs, in order.
fn under(reader: &dyn RecordReader, request: &str) -> Vec<String> {
    let mut scope = reader.read_scope(ReadClass::Foreground).unwrap();
    let mut acts = Vec::new();
    scope
        .query(
            "SELECT act || ' ' || COALESCE(detail, '') FROM operational WHERE caused_by = ?1 \
             OR caused_by IN (SELECT id FROM operational WHERE caused_by = ?1) ORDER BY seq",
            &[Param::Text(request)],
            &mut |row| {
                acts.push(row.value(0)?.text().unwrap_or_default().to_owned());
                Ok(Flow::Continue)
            },
        )
        .unwrap();
    acts
}

fn has(acts: &[String], act: &str) -> bool {
    acts.iter().any(|a| a.split(' ').next() == Some(act))
}

fn mcp_session(
    root: &Path,
    address: std::net::SocketAddr,
    outbox: &Path,
    input: &str,
) -> std::process::Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_mentis-mcp"))
        .args([
            "--record",
            root.to_str().unwrap(),
            "--via",
            &format!("http://{address}"),
            "--session",
            "codex",
            "--host",
            "fresh-host",
            "--outbox",
            outbox.to_str().unwrap(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    child.wait_with_output().unwrap()
}

fn outbox_is_empty(root: &Path) -> bool {
    let Ok(entries) = fs::read_dir(root) else {
        return true;
    };
    entries.filter_map(Result::ok).all(|entry| {
        let path = entry.path();
        if path.is_dir() {
            outbox_is_empty(&path)
        } else {
            path.extension().and_then(|e| e.to_str()) != Some("jsonl")
                || fs::read_to_string(path).unwrap_or_default().is_empty()
        }
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_brain_made_without_python_takes_an_agent_and_runs_what_it_is_asked() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("new-brain-agent-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let root = dir.join("brain");
    // what `mentis brain create` does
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
    let digest: String = Sha256::digest(TOKEN.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    std::fs::write(
        dir.join("brain.owner-auth.json"),
        json!({"format": 1, "install": "newbrain", "passphrase": {},
               "sessions": [{"sha256": digest, "expires": 4_000_000_000_u64, "kind": "bearer"}]})
        .to_string(),
    )
    .unwrap();
    let reader = front::brain::open::<front::brain::Opener>(&root).unwrap();

    // This integration-test binary contains one test, so its launch setting cannot race another.
    unsafe { std::env::set_var("MENTIS_DISPATCH", "rust") };
    unsafe { std::env::set_var("MENTIS_RUST_WRITES", mentis_install::runtime::CORE_WRITES) };
    unsafe { std::env::set_var("MENTIS_TAIL_DIR", &dir) };
    let running = front::start_with(
        Config {
            brain: root.clone(),
            workspace: dir.clone(),
            host: "127.0.0.1".into(),
            port: 0,
            upstream: "127.0.0.1:9".parse().unwrap(),
            dist,
            route_table: Some(repo_root().join("crates/mentis-server/route-table.no-python.json")),
            secret: "new-brain-agent".into(),
            drain_limit: Duration::from_secs(2),
            mars: vec![
                interpreter(),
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

    // A standalone installation's exact route table and native-write setting take a fresh Brain
    // from first session through a keyed worker write without a Python capability host.
    let (status, session) = send(
        address,
        "POST",
        "/api/worker/session",
        Some(&json!({"runtime": "codex", "host": "fresh-host"})),
    )
    .await;
    assert_eq!(status, 200, "{session}");
    assert_eq!(session["alias"], "@Codex-CLI-fresh-host", "{session}");
    let grant = session["grant"].as_str().unwrap();
    // A hand-started session holds no MARS run identity, so it is not given what only one means
    // (`arm_detached`). The native door refuses it in Python's structured 403 words before
    // looking at the operation's shape.
    let (status, unadmitted) = send_with_grant(
        address,
        "POST",
        "/api/worker",
        Some(&json!({"op": "arm_detached", "args": {"text": "not mine"}})),
        Some(grant),
    )
    .await;
    assert_eq!(status, 403, "{unadmitted}");
    let held = mentis_ops::rules::permitted::permitted(Some("manual-session"), None);
    let expected: Value = serde_json::from_str(
        &mentis_ops::rules::permitted::not_permitted_body(
            "arm_detached",
            Some("manual-session"),
            &held,
        ),
    )
    .unwrap();
    assert_eq!(unadmitted, expected);

    // It posts with no request, where it may write (D3b), answered without Python.
    let (status, posted) = send_with_grant(
        address,
        "POST",
        "/api/worker",
        Some(&json!({"op": "respond", "args": {
            "conversation": welcome, "text": "a note from the terminal", "op_key": "post-1"
        }})),
        Some(grant),
    )
    .await;
    assert_eq!(status, 200, "{posted}");
    assert_eq!(posted["conversation"], welcome, "{posted}");
    assert!(posted["turn"].as_str().is_some_and(|t| !t.is_empty()), "{posted}");

    let (status, foreign_topic) = send_with_grant(
        address,
        "POST",
        "/api/worker",
        Some(&json!({"op": "open_topic", "args": {
            "conversation": welcome, "name": "Not this session's place", "op_key": "foreign-topic"
        }})),
        Some(grant),
    )
    .await;
    assert_eq!(status, 403, "{foreign_topic}");
    assert_eq!(foreign_topic["kind"], "PermissionError", "{foreign_topic}");
    assert_eq!(foreign_topic["refusal"]["boundary"], "place", "{foreign_topic}");
    assert_eq!(foreign_topic["refusal"]["op"], "open_topic", "{foreign_topic}");
    assert!(foreign_topic["error"].as_str().is_some_and(|words| {
        words.contains("was dispatched into None and may act there") && words.contains("is neither")
    }), "{foreign_topic}");

    let (status, owed) = send(address, "GET", "/api/owed", None).await;
    assert_eq!(status, 200, "{owed}");
    assert_eq!(owed["error"], "whose obligations? name a participant", "{owed}");

    let unknown = "run-ffffffffffff";
    let (status, stopped) = send(
        address,
        "POST",
        &format!("/api/runs/{unknown}/stop"),
        Some(&json!({})),
    )
    .await;
    assert_eq!(status, 400, "{stopped}");
    assert_eq!(stopped["error"], format!("'{unknown}' is not a recorded run"));
    assert_eq!(stopped["kind"], "_BadRequest", "{stopped}");

    let contribution = json!({"op": "contribute", "args": {
        "kind": "observation", "text": "fresh Brain contribution", "op_key": "fresh-1"
    }});
    let (status, contributed) = send_with_grant(
        address,
        "POST",
        "/api/worker",
        Some(&contribution),
        Some(grant),
    )
    .await;
    assert_eq!(
        status,
        200,
        "{contributed}; trace: {}",
        std::fs::read_to_string(dir.join("trace.jsonl")).unwrap_or_default()
    );
    let (status, ended) = send(
        address,
        "POST",
        "/api/worker/session/end",
        Some(&json!({"grant": grant})),
    )
    .await;
    assert_eq!(status, 200, "{ended}");
    assert_eq!(ended["ended"], session["execution"], "{ended}");

    let add = format!("/api/conversations/{welcome}/participants");
    let asked = json!({"alias": "@Helper", "author": owner, "op": "add-helper"});
    let (status, added) = send(address, "POST", &add, Some(&asked)).await;
    assert_eq!(status, 200, "{added}");
    assert_eq!(added["created"], true, "{added}");
    let helper = added["participant"].as_str().unwrap().to_owned();
    let (status, replayed) = send(address, "POST", &add, Some(&asked)).await;
    assert_eq!(
        (status, &replayed["replayed"]),
        (200, &json!(true)),
        "{replayed}"
    );
    assert_eq!(replayed["participant"], helper.as_str());
    let (status, reserved) = send(address, "POST", &add, Some(&json!({"alias": "@claude"}))).await;
    assert_eq!(status, 200, "{reserved}");
    assert_eq!(reserved["reserved"], "claude", "{reserved}");

    // the composer finds the new agent, and the Conversation lists who takes part
    let (status, found) = send(
        address,
        "GET",
        "/fluid/api/participants?q=help&limit=8&runtimes=1",
        None,
    )
    .await;
    assert_eq!(status, 200, "{found}");
    assert!(found.to_string().contains(&helper), "{found}");
    let (status, fields) = send(
        address,
        "GET",
        &format!("/api/conversations/{welcome}?fields=participants"),
        None,
    )
    .await;
    assert_eq!(status, 200, "{fields}");
    assert!(fields.to_string().contains(&helper), "{fields}");

    let post = json!({"conversation": welcome, "author": owner, "text": "Say you are ready.",
        "parts": [{"type": "text", "text": "Say you are ready."}], "addressed_to": [helper],
        "topics": [], "because": null, "action": "ask-participant", "op": "ask-helper",
        "dispatch": [{"participant": helper, "runtime": null, "model": null, "effort": null,
                      "persona": null, "new_instance": false, "coordinate": false}]});
    let (status, answer) = send(address, "POST", "/fluid/api/posts", Some(&post)).await;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(answer["dispatched"], 1, "{answer}");
    let request = answer["expectations"][0].as_str().unwrap().to_owned();

    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let acts = under(reader.as_ref(), &request);
        if has(&acts, "expectation-met") {
            for act in ["execution-started", "result-returned", "outcome-claimed"] {
                assert!(has(&acts, act), "{act}: {acts:#?}");
            }
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the request never completed: {acts:#?}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // activity and the result, as the owner's screens read them
    let (status, activity) = send(address, "GET", "/api/activity", None).await;
    assert_eq!(status, 200, "{activity}");
    assert!(
        activity.to_string().contains("result-returned"),
        "{activity}"
    );
    let (status, thread) = send(
        address,
        "GET",
        &format!("/fluid/api/search?conversation={welcome}&q=native%20stand-in"),
        None,
    )
    .await;
    assert_eq!(status, 200, "{thread}");
    assert!(
        thread.to_string().contains("native stand-in answer"),
        "{thread}"
    );

    // A later session can ask natively about the dispatched run even though that run is no longer
    // current. This is the fresh-model path: no earlier overview call primed the kept reader.
    let (status, overview_session) = send(
        address,
        "POST",
        "/api/worker/session",
        Some(&json!({"runtime": "codex", "host": "overview-host"})),
    )
    .await;
    assert_eq!(status, 200, "{overview_session}");
    let overview_grant = overview_session["grant"].as_str().unwrap();
    let (status, overview) = send_with_grant(
        address,
        "POST",
        "/api/worker",
        Some(&json!({"op": "work_overview", "args": {"conversation": welcome}})),
        Some(overview_grant),
    )
    .await;
    assert_eq!(status, 200, "{overview}");
    assert_eq!(overview["counts"]["completed"], 1, "{overview}");
    assert_eq!(overview["stage_counts"]["ended"], 1, "{overview}");
    let (status, _) = send(
        address,
        "POST",
        "/api/worker/session/end",
        Some(&json!({"grant": overview_grant})),
    )
    .await;
    assert_eq!(status, 200);

    // A compatibility-only malformed write is terminal in a Python-free installation. Exercise
    // the real hand-started MCP bridge twice in one process and once after a fresh process: no
    // resend notice and no pending outbox survives the 422 refusal.
    let outbox = dir.join("mcp-outbox");
    let initialize = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": "2024-11-05", "capabilities": {}
    }});
    let malformed = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {
        "name": "propose_material", "arguments": {
            "kind": "note", "body": {"text": "bad basis shape"}, "basis": 123
        }
    }});
    let missing_context = json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {
        "name": "propose_material", "arguments": {
            "kind": "rule", "body": {"text": "Count waders at high water."},
            "in_context": "ent-000000000000"
        }
    }});
    let contextual_rule = json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {
        "name": "propose_material", "arguments": {
            "kind": "rule", "body": {"text": "Count waders at low water."},
            "in_context": welcome
        }
    }});
    let orient = json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {
        "name": "orient", "arguments": {}
    }});
    let input = format!("{initialize}\n{malformed}\n{missing_context}\n{contextual_rule}\n{orient}\n");
    let first = tokio::task::spawn_blocking({
        let root = root.clone();
        let outbox = outbox.clone();
        move || mcp_session(&root, address, &outbox, &input)
    })
    .await
    .unwrap();
    assert!(first.status.success(), "{}", String::from_utf8_lossy(&first.stderr));
    let first_out = String::from_utf8_lossy(&first.stdout);
    let replies: Vec<Value> = first_out
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .collect();
    let reply = |id: i64| -> &Value {
        replies
            .iter()
            .find(|v| v["id"].as_i64() == Some(id))
            .unwrap_or_else(|| panic!("missing reply {id} in {first_out}"))
    };
    let r2 = reply(2).to_string();
    assert!(r2.contains("not supported in this installation"), "{r2}");
    assert!(r2.contains("nothing was done"), "{r2}");
    let r3 = reply(3);
    assert_eq!(r3["result"]["isError"], Value::Bool(true), "{r3}");
    assert!(r3.to_string().contains("the record holds no such reference: 'ent-000000000000'"), "{r3}");
    let r4 = reply(4);
    assert_ne!(r4["result"]["isError"], Value::Bool(true), "{r4}");
    assert!(r4.to_string().contains("adoption_requested"), "{r4}");
    let _ = reply(5);
    assert!(!first_out.contains("KEPT IN THIS SESSION'S OUTBOX"), "{first_out}");
    assert!(!String::from_utf8_lossy(&first.stderr).contains("resent"));
    assert!(outbox_is_empty(&outbox), "outbox retained a terminal refusal");

    let fresh_input = format!("{initialize}\n{orient}\n");
    let fresh = tokio::task::spawn_blocking({
        let root = root.clone();
        let outbox = outbox.clone();
        move || mcp_session(&root, address, &outbox, &fresh_input)
    })
    .await
    .unwrap();
    assert!(fresh.status.success(), "{}", String::from_utf8_lossy(&fresh.stderr));
    assert!(!String::from_utf8_lossy(&fresh.stderr).contains("resent"));
    assert!(outbox_is_empty(&outbox), "fresh session found a pending refusal");

    // the owner's own token also records a note
    let note = json!({"conversation": welcome, "author": owner, "text": "Noted.",
        "action": "record-only", "op": "note-1"});
    let (status, noted) = send(address, "POST", "/fluid/api/posts", Some(&note)).await;
    assert_eq!(status, 200, "{noted}");
    serving.abort();
}

//! A new Brain takes an agent with no Python (m7offline2 finding 1): the Brain `mentis brain
//! create` makes, served by the Python-free route table with the owner signed in, adds an agent
//! Participant and is asked something, and native dispatch runs it to a returned result. Nothing
//! Python writes or reads the Brain; the interpreter here only plays the runtime behind MARS.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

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

    // the owner's own token also records a note
    let note = json!({"conversation": welcome, "author": owner, "text": "Noted.",
        "action": "record-only", "op": "note-1"});
    let (status, noted) = send(address, "POST", "/fluid/api/posts", Some(&note)).await;
    assert_eq!(status, 200, "{noted}");
    serving.abort();
}

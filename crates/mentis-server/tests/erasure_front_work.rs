//! The owner's permanent deletion of a Conversation that has agent work recorded in it, on a Brain
//! made without Python (nperase): the Brain `mentis brain create` makes, served by the Python-free
//! route table with the owner signed in, takes an agent and asks it something there; native
//! dispatch runs it to a returned result. Trash's work check walks that work natively and finds it
//! settled, so the Conversation goes to Trash and is permanently deleted from it, as Quiet's Danger
//! Zone does it: the request, its run, the agent's answer and the owner's words are found nowhere
//! afterwards and are in no file of the Brain. Nothing Python reads or writes the Brain; the
//! interpreter only plays the runtime behind MARS, and the upstream is a closed port.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use mentis_record::{Flow, Param, ReadClass, RecordReader};
use mentis_server::front::{self, Config};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const TOKEN: &str = "erasure-front-work-owner-token";
const SECRET: &str = "FORGETWORKq3 what the agent was asked";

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
    let body = body.map(Value::to_string).unwrap_or_default();
    let framing = if method == "GET" {
        String::new()
    } else {
        format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        )
    };
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream
        .write_all(
            format!(
                "{method} {path} HTTP/1.1\r\nHost: {address}\r\nX-Mentis-Client: 1\r\n\
                 Authorization: Bearer {TOKEN}\r\n{framing}Connection: close\r\n\r\n{body}"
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
            "SELECT act FROM operational WHERE caused_by = ?1 \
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

/// Every file of the Brain and beside it that holds these words (`erasure_files.rs`'s scan).
fn holds(root: &Path, words: &str) -> Vec<PathBuf> {
    fn walk(at: &Path, out: &mut Vec<PathBuf>) {
        if at.is_dir() {
            for entry in std::fs::read_dir(at).unwrap() {
                walk(&entry.unwrap().path(), out);
            }
        } else {
            out.push(at.to_path_buf());
        }
    }
    let mut files = Vec::new();
    walk(root.parent().unwrap(), &mut files);
    let mut found = Vec::new();
    for file in files {
        let Ok(bytes) = std::fs::read(&file) else {
            continue; // a lock another holder keeps
        };
        if bytes.windows(words.len()).any(|w| w == words.as_bytes()) {
            found.push(file);
        }
    }
    found
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_conversation_with_agent_work_is_permanently_deleted_without_python() {
    let base = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("erasure-front-work-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    // The Brain and what sits beside it, apart from the runtime's own trace (MARS's, not the Brain's).
    let dir = base.join("install");
    let tail = base.join("tail");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::create_dir_all(&tail).unwrap();
    let root = dir.join("brain");
    // what `mentis brain create` does
    mentis_record::Brain::create(&root).unwrap();
    let (owner, welcome) = mentis_install::initialize_new_brain(&root).unwrap();
    let dist = base.join("dist");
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
    unsafe { std::env::set_var("MENTIS_TAIL_DIR", &tail) };
    let running = front::start_with(
        Config {
            brain: root.clone(),
            workspace: dir.clone(),
            host: "127.0.0.1".into(),
            port: 0,
            upstream: "127.0.0.1:9".parse().unwrap(),
            dist,
            route_table: Some(repo_root().join("crates/mentis-server/route-table.no-python.json")),
            secret: "erasure-front-work".into(),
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

    // An agent, and a Conversation where the owner asks it something.
    let open = json!({"author": owner, "name": "Work to forget", "op": "open-work"});
    let (status, opened) = send(address, "POST", "/fluid/api/conversations", Some(&open)).await;
    assert_eq!(status, 201, "{opened}");
    let cid = opened["conversation"].as_str().unwrap().to_owned();
    let asked = json!({"alias": "@Helper", "author": owner, "op": "add-helper"});
    let (status, added) = send(
        address,
        "POST",
        &format!("/api/conversations/{cid}/participants"),
        Some(&asked),
    )
    .await;
    assert_eq!(status, 200, "{added}");
    let helper = added["participant"].as_str().unwrap().to_owned();
    let post = json!({"conversation": cid, "author": owner, "text": SECRET,
        "parts": [{"type": "text", "text": SECRET}], "addressed_to": [helper],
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
        if acts.iter().any(|a| a == "expectation-met") {
            for act in ["execution-started", "result-returned"] {
                assert!(acts.iter().any(|a| a == act), "{act}: {acts:#?}");
            }
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the request never completed: {acts:#?}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let search = format!("/fluid/api/search?conversation={cid}&q=native%20stand-in");
    let (status, thread) = send(address, "GET", &search, None).await;
    assert_eq!(status, 200, "{thread}");
    assert!(
        thread.to_string().contains("native stand-in answer"),
        "{thread}"
    );

    // To Trash: the work in it is settled, as Trash's check reads it.
    let (status, trashed) = send(
        address,
        "POST",
        &format!("/fluid/api/conversations/{cid}/trash"),
        Some(&json!({"author": owner})),
    )
    .await;
    assert_eq!(status, 200, "{trashed}");
    let (status, impact) = send(
        address,
        "GET",
        &format!("/fluid/api/conversations/{cid}/deletion-impact"),
        None,
    )
    .await;
    assert_eq!(status, 200, "{impact}");
    let token = impact["token"].as_str().unwrap().to_owned();

    // Permanently deleted: the deletion walks the same work again, inside its write.
    let delete = format!("/fluid/api/conversations/{cid}/delete");
    let (status, deleted) = send(
        address,
        "POST",
        &delete,
        Some(&json!({"author": owner, "token": token})),
    )
    .await;
    assert_eq!(status, 200, "{deleted}");
    assert_eq!(deleted["deleted"], true, "{deleted}");
    assert!(deleted["erased_rows"].as_u64().unwrap() > 0, "{deleted}");
    let tomb_path = format!("/fluid/api/conversations/{cid}/tombstone");
    let began = Instant::now();
    let tomb = loop {
        let (status, tomb) = send(address, "GET", &tomb_path, None).await;
        assert_eq!(status, 200, "{tomb}");
        if tomb["physical_cleanup"]["status"] != "pending"
            || began.elapsed() > Duration::from_secs(30)
        {
            break tomb;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert_eq!(tomb["physical_cleanup"]["status"], "completed", "{tomb}");

    // Nothing of it comes back: not restored, not found, in no file of the Brain.
    let (status, restored) = send(
        address,
        "POST",
        &format!("/fluid/api/conversations/{cid}/restore"),
        Some(&json!({"author": owner})),
    )
    .await;
    assert_ne!(status, 200, "{restored}");
    let (_, thread) = send(address, "GET", &search, None).await;
    assert!(
        !thread.to_string().contains("native stand-in answer"),
        "{thread}"
    );
    let (_, found) = send(address, "GET", "/api/references?q=FORGETWORKq3", None).await;
    assert!(!found.to_string().contains("FORGETWORKq3"), "{found}");
    // The Welcome Conversation is untouched.
    let (status, listed) = send(
        address,
        "GET",
        &format!("/fluid/api/conversations?ids={welcome}"),
        None,
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(listed["conversations"][0]["id"], welcome.as_str());

    serving.abort();
    assert_eq!(holds(&root, "FORGETWORKq3"), Vec::<PathBuf>::new());
    assert_eq!(
        holds(&root, "native stand-in answer"),
        Vec::<PathBuf>::new()
    );
}

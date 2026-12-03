//! The governance doors with no Python: a Brain `mentis brain create` makes, served by the
//! Python-free route table. The owner's reads are answered, the suitability decisions and an
//! arrival are recorded by the front's writer, and both families keep the owner's door in front.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use mentis_server::front::{self, Config};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const TOKEN: &str = "governance-front-owner-token";

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

async fn send(
    address: SocketAddr,
    method: &str,
    path: &str,
    body: Option<&Value>,
    headers: &str,
) -> (u16, Value) {
    let body = body.map(Value::to_string).unwrap_or_default();
    let framing = if method == "GET" {
        String::new()
    } else if body.is_empty() {
        "Content-Length: 0\r\n".to_owned()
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
                "{method} {path} HTTP/1.1\r\nHost: {address}\r\n{headers}{framing}\
                 Connection: close\r\n\r\n{body}"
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

async fn send_bytes(address: SocketAddr, path: &str, body: &[u8], headers: &str) -> (u16, Value) {
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream
        .write_all(
            format!(
                "POST {path} HTTP/1.1\r\nHost: {address}\r\n{headers}Content-Length: {}\r\n\
                 Connection: close\r\n\r\n",
                body.len()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    stream.write_all(body).await.unwrap();
    stream.shutdown().await.unwrap();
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
async fn a_brain_served_without_python_answers_and_records_governance() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("governance-front-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let root = dir.join("brain");
    mentis_record::Brain::create(&root).unwrap();
    let (owner, conversation) = mentis_install::initialize_new_brain(&root).unwrap();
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
        json!({"format": 1, "install": "governance", "passphrase": {},
               "sessions": [{"sha256": digest, "expires": 4_000_000_000_u64, "kind": "bearer"}]})
        .to_string(),
    )
    .unwrap();
    let reader = front::brain::open::<front::brain::Opener>(&root).unwrap();
    let brain = front::brain::key(&root, reader.as_ref()).unwrap().unwrap();
    // This integration-test binary has one test, so its native-write selection cannot race.
    unsafe { std::env::set_var("MENTIS_RUST_WRITES", "session_grant,ladder_writes") };
    let running = front::start_with(
        Config {
            brain: root.clone(),
            workspace: dir.clone(),
            host: "127.0.0.1".into(),
            port: 0,
            upstream: "127.0.0.1:9".parse().unwrap(),
            dist,
            route_table: Some(repo_root().join("crates/mentis-server/route-table.no-python.json")),
            secret: "governance-front".into(),
            drain_limit: Duration::from_secs(2),
            // Never started: nothing here asks an agent.
            mars: vec!["mars-not-started".into()],
            lanes: None,
            public_origin: None,
        },
        reader,
    )
    .await
    .unwrap();
    let address = running.address;
    let serving = tokio::spawn(running.serve());
    let signed = format!(
        "X-Mentis-Client: 1\r\nX-Mentis-Brain: {brain}\r\nAuthorization: Bearer {TOKEN}\r\n"
    );
    let unsigned = "X-Mentis-Client: 1\r\n";
    let get = async |path: &str| send(address, "GET", path, None, &signed).await;
    let post =
        async |path: &str, body: Option<&Value>| send(address, "POST", path, body, &signed).await;

    for path in [
        "/api/kinds",
        "/api/provenance",
        "/api/neighborhood?entry=ent-000000000000",
        "/api/who/ent-000000000000",
        "/api/operational?limit=1",
        "/api/entries/ent-000000000000",
        "/api/entries/ent-000000000000/activities",
        "/api/governed",
        "/fluid/api/governed",
        "/api/governance/authoring",
        "/fluid/api/governance/authoring",
        "/api/governance/subjects",
        "/api/governance/applies",
        "/api/governance/questions?question=changed",
        "/api/ladder/items",
        "/api/ladder/adopted",
        "/api/ladder/browse",
        "/api/ladder/browse?view=needs-you&limit=1",
        "/api/ladder/summaries/missing",
        "/api/ladder/adoption",
        "/api/ladder/resolve?ref=ent-000000000000",
        "/api/suitability",
    ] {
        let (status, body) = get(path).await;
        assert_eq!(status, 200, "{path}: {body}");
        assert!(body.is_object(), "{path}: {body}");
    }

    // `brain create` itself records the owner. Follow that concrete entry through the detail and
    // activity doors that Quiet uses; this is not merely the handlers' synthetic missing case.
    let (status, detail) = get(&format!("/api/entries/{owner}")).await;
    assert_eq!(status, 200, "{detail}");
    assert_eq!(detail["id"], owner, "{detail}");
    let (status, activities) = get(&format!("/api/entries/{owner}/activities")).await;
    assert_eq!(status, 200, "{activities}");
    assert_eq!(activities["entry"], owner, "{activities}");
    assert_eq!(activities["kind"], "participant", "{activities}");
    assert!(activities["activities"].is_null(), "{activities}");

    // The real browser flow: stage bytes, attach them to a record-only post, read the Admission
    // reference that write recorded, then resolve it through the native Ladder door.
    let upload_headers = format!("{signed}X-Mentis-Upload: 1\r\nContent-Type: text/plain\r\n");
    let (status, staged) = send_bytes(
        address,
        "/api/artifacts",
        b"native admission evidence",
        &upload_headers,
    )
    .await;
    assert_eq!(status, 200, "{staged}");
    let staged_ref = staged["staged"].as_str().expect("the staged bytes");
    let posted = json!({
        "author": owner,
        "conversation": conversation,
        "action": "record-only",
        "parts": [{"type": "file", "ref": staged_ref, "media_type": "text/plain",
                   "alt": "evidence.txt"}],
        "text": "",
        "addressed_to": [],
        "topics": [],
        "because": null,
        "dispatch": [],
        "op": "nprecord-admission"
    });
    let (status, posted) = post("/fluid/api/posts", Some(&posted)).await;
    assert_eq!(status, 200, "{posted}");
    let post_id = posted["post"].as_str().expect("the recorded post");
    let (status, post_detail) = get(&format!("/api/entries/{post_id}")).await;
    assert_eq!(status, 200, "{post_detail}");
    let admission = post_detail["body"]["parts"][0]["ref"]
        .as_str()
        .expect("the admitted attachment");
    assert!(admission.starts_with("adm-"), "{post_detail}");
    let (status, resolved) = get(&format!("/api/ladder/resolve?ref={admission}")).await;
    assert_eq!(status, 200, "{resolved}");
    assert_eq!(resolved["ref"], admission, "{resolved}");

    let statement = json!({"pattern": "claude-*", "reasoning_max": "deep",
                           "basis": "the owner says"});
    // The owner's door, before anything is read or written.
    let (status, _) = send(address, "GET", "/api/suitability", None, unsigned).await;
    assert_eq!(status, 401);
    // These record reads have Python's read authority: the client/Brain door applies, but they do
    // not require the owner's bearer session (unlike suitability below).
    for path in [
        format!("/api/entries/{owner}"),
        format!("/api/entries/{owner}/activities"),
        format!("/api/ladder/resolve?ref={admission}"),
    ] {
        let (status, _) = send(address, "GET", &path, None, unsigned).await;
        assert_eq!(status, 200, "{path}");
    }
    let (status, _) = send(
        address,
        "POST",
        "/api/suitability",
        Some(&statement),
        unsigned,
    )
    .await;
    assert_eq!(status, 401);
    // The client header, as on every API route.
    let bare = format!("Authorization: Bearer {TOKEN}\r\n");
    let (status, _) = send(address, "POST", "/api/suitability", Some(&statement), &bare).await;
    assert_ne!(status, 200);
    // A write from another origin, refused before anything else is looked at.
    let foreign = format!("{signed}Origin: https://elsewhere.example\r\n");
    for path in [
        "/api/suitability",
        "/api/governance/arrive",
        "/api/ladder/summaries",
        "/api/ladder/summaries/ent-000000000000",
    ] {
        let (status, refused) = send(address, "POST", path, Some(&statement), &foreign).await;
        assert_eq!(status, 403, "{path}: {refused}");
    }
    let (_, before) = get("/api/suitability").await;
    assert_eq!(before["history"], json!([]), "{before}");

    let (status, made) = post("/api/suitability", Some(&statement)).await;
    assert_eq!(status, 200, "{made}");
    assert_eq!(made["stands"], true, "{made}");
    let act = made["act"].as_str().unwrap().to_owned();
    let (_, after) = get("/api/suitability").await;
    assert_eq!(after["history"][0]["id"], act.as_str(), "{after}");
    assert_eq!(after["history"][0]["actor"], owner.as_str(), "{after}");
    let (status, refused) = post("/api/suitability/opr-000000000000/establish", None).await;
    assert_eq!(status, 400, "{refused}");
    assert_eq!(refused["error"], "name a pending suitability proposal");
    let end = format!("/api/suitability/{act}/supersede");
    let (status, ended) = post(&end, Some(&json!({"why": "measured again"}))).await;
    assert_eq!(status, 200, "{ended}");
    let (status, twice) = post(&end, Some(&json!({"why": "twice"}))).await;
    assert_eq!(status, 400, "{twice}");

    let arrive = json!({"participant": owner});
    for _ in 0..2 {
        let (status, arrived) = post("/api/governance/arrive", Some(&arrive)).await;
        assert_eq!(status, 200, "{arrived}");
        assert!(arrived["arrival"].as_str().unwrap().starts_with("opr-"));
    }
    let (status, since) = get(&format!("/api/governance/since?participant={owner}")).await;
    assert_eq!(status, 200, "{since}");
    assert_eq!(since["arrivals"], 2, "{since}");
    // A shape this build doesn't own is said to be unavailable, never forwarded to nothing.
    let (status, unavailable) = post("/api/governance/arrive", Some(&json!([1]))).await;
    assert_eq!(status, 503, "{unavailable}");

    // The owner keeps a summary of a record, and forgets it: presentation only.
    let keep = format!("/api/ladder/summaries/{owner}");
    let (status, kept) = post(
        &keep,
        Some(&json!({"attributed_to": owner, "summary": "  The  owner. "})),
    )
    .await;
    assert_eq!(status, 200, "{kept}");
    assert_eq!(kept["summary"]["text"], "The owner.", "{kept}");
    assert_eq!(kept["summary"]["source"], "written", "{kept}");
    let (status, refused) = post(&keep, Some(&json!({"summary": "no one says who"}))).await;
    assert_eq!(status, 200, "{refused}");
    assert_eq!(refused["field"], "attributed_to", "{refused}");
    let (status, gone) = post(&keep, Some(&json!({"attributed_to": owner, "remove": true}))).await;
    assert_eq!(status, 200, "{gone}");
    assert_eq!(gone["summary"]["source"], "derived", "{gone}");
    let (status, unavailable) = post("/api/ladder/summaries", Some(&json!([1]))).await;
    assert_eq!(status, 503, "{unavailable}");

    // A native manual session is an agent, not the owner. Its adoptable proposals reach Needs You;
    // the owner's six generic entry decisions stay entirely inside this Python-free front.
    // Session creation follows Python's separate door rule: it names no Brain in the header (the
    // optional Brain belongs in the body). The record reads above do name the served Brain.
    let session_headers = format!(
        "X-Mentis-Client: 1\r\nAuthorization: Bearer {TOKEN}\r\n"
    );
    let (status, session) = send(
        address,
        "POST",
        "/api/worker/session",
        Some(&json!({"runtime": "codex", "host": "npgov-test"})),
        &session_headers,
    )
    .await;
    assert_eq!(status, 200, "{session}");
    let grant = session["grant"].as_str().unwrap();
    let worker_headers = format!("X-Mentis-Client: 1\r\nX-Mentis-Worker: {grant}\r\n");
    let propose = async |key: &str, text: &str| {
        send(
            address,
            "POST",
            "/api/worker",
            Some(&json!({"op": "propose_material", "args": {
                "kind": "lesson", "body": {"text": text, "limits": "this proof"},
                "basis": [owner], "because": "the agent found it", "op_key": key
            }})),
            &worker_headers,
        )
        .await
    };
    let mut proposed = Vec::new();
    for (key, text) in [
        ("npgov-adopt", "owner should adopt this"),
        ("npgov-decline", "owner should decline this"),
        ("npgov-old", "first established lesson"),
        ("npgov-new", "replacement established lesson"),
    ] {
        let (status, answer) = propose(key, text).await;
        assert_eq!(status, 200, "session={session}; answer={answer}");
        assert!(answer["request"].is_string(), "{answer}");
        proposed.push(answer["entry"].as_str().unwrap().to_owned());
    }
    let (_, needs_you) = get("/api/ladder/browse?view=needs-you&limit=100").await;
    for entry in &proposed {
        assert!(needs_you.to_string().contains(entry), "{entry}: {needs_you}");
    }

    let owner_act = |entry: &str, act: &str, more: Value| {
        let path = format!("/api/entries/{entry}/{act}");
        let mut body = json!({"attributed_to": owner, "because": "the owner decided"});
        for (name, value) in more.as_object().unwrap() {
            body[name] = value.clone();
        }
        (path, body)
    };
    let (path, body) = owner_act(&proposed[0], "adopt", json!({}));
    let (status, adopted) = post(&path, Some(&body)).await;
    assert_eq!(status, 200, "{adopted}");
    assert_eq!(adopted["standing"]["stands"], true, "{adopted}");
    let (path, body) = owner_act(&proposed[1], "decline", json!({}));
    let (status, declined) = post(&path, Some(&body)).await;
    assert_eq!(status, 200, "{declined}");
    assert!(declined["declined"].as_array().is_some_and(|rows| !rows.is_empty()), "{declined}");
    for entry in &proposed[2..] {
        let (path, body) = owner_act(entry, "establish", json!({}));
        let (status, established) = post(&path, Some(&body)).await;
        assert_eq!(status, 200, "{established}");
    }
    let (path, body) = owner_act(
        &proposed[2],
        "supersede",
        json!({"replacement": proposed[3]}),
    );
    let (status, superseded) = post(&path, Some(&body)).await;
    assert_eq!(status, 200, "{superseded}");
    assert_eq!(superseded["standing"]["stands"], false, "{superseded}");

    let (path, body) = owner_act(&proposed[0], "adopt", json!({}));
    let (status, refused) = send(
        address, "POST", &path, Some(&body), &worker_headers,
    ).await;
    assert_eq!(status, 403, "{refused}");

    serving.abort();
}

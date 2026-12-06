//! The governance doors with no Python: a Brain `mentis brain create` makes, served by the
//! Python-free route table. The owner's reads are answered, the suitability decisions and an
//! arrival are recorded by the front's writer, and both families keep the owner's door in front.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use mentis_server::front::{self, Config};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const TOKEN: &str = "governance-front-owner-token";

/// A compatibility server whose answer makes any accidental forward unmistakable.
async fn compatibility_server(entry_posts: Arc<AtomicUsize>) -> SocketAddr {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let entry_posts = entry_posts.clone();
            tokio::spawn(async move {
                let mut got = Vec::new();
                let mut chunk = [0; 8192];
                while !got.windows(4).any(|part| part == b"\r\n\r\n") {
                    match stream.read(&mut chunk).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => got.extend_from_slice(&chunk[..n]),
                    }
                }
                if got.starts_with(b"POST /api/entries/") {
                    entry_posts.fetch_add(1, Ordering::SeqCst);
                }
                let body = b"{\"compat\":\"python\"}";
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let mut answer = head.into_bytes();
                answer.extend_from_slice(body);
                let _ = stream.write_all(&answer).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    address
}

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
    unsafe {
        std::env::set_var(
            "MENTIS_RUST_WRITES",
            "session_grant,ladder_writes,entry_writes,entry_governance_writes",
        )
    };
    let running = front::start_with(
        Config {
            brain: root.clone(),
            workspace: dir.clone(),
            host: "127.0.0.1".into(),
            port: 0,
            upstream: "127.0.0.1:9".parse().unwrap(),
            dist: dist.clone(),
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
    // Whatever follows `/api/entries/` is the id asked about: Python says nothing holds it, and
    // so does the front, with Python nowhere.
    for (path, field, id) in [
        ("/api/entries/", "id", ""),
        ("/api/entries/a/b", "id", "a/b"),
        ("/api/entries//activities", "entry", ""),
        ("/api/entries/a/b/activities", "entry", "a/b"),
        ("/api/entries/activities", "entry", ""),
    ] {
        let (status, body) = get(path).await;
        assert_eq!(status, 200, "{path}: {body}");
        assert_eq!(body[field], json!(id), "{path}: {body}");
        assert_eq!(body["missing"], json!(true), "{path}: {body}");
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
        "/api/entries",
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

    // Quiet's real generic-author flow: record a candidate, then record a lesson whose required
    // basis is written atomically with it. No Python process exists behind this front.
    let candidate = json!({"kind": "rule", "body": {"text": "Measure first."},
        "attributed_to": owner, "establish": false, "falsifier": "", "links": []});
    let (status, refused) = send(address, "POST", "/api/entries", Some(&candidate), unsigned).await;
    assert_eq!(status, 401, "{refused}");
    let (status, made_candidate) = post("/api/entries", Some(&candidate)).await;
    assert_eq!(status, 200, "{made_candidate}");
    assert_eq!(
        made_candidate["standing"]["stands"], false,
        "{made_candidate}"
    );
    let candidate_id = made_candidate["entry"].as_str().unwrap().to_owned();
    let established = json!({"kind": "rule", "body": {"text": "Stand now."},
        "attributed_to": owner, "establish": true, "links": []});
    let (status, made_established) = post("/api/entries", Some(&established)).await;
    assert_eq!(status, 200, "{made_established}");
    assert_eq!(
        made_established["standing"]["stands"], true,
        "{made_established}"
    );
    assert_eq!(
        made_established["standing"]["established_by"]
            .as_array()
            .unwrap()
            .len(),
        1,
        "{made_established}"
    );
    let established_id = made_established["entry"].as_str().unwrap().to_owned();
    let lesson = json!({"kind": "lesson", "body": {"text": "Measurement matters."},
        "attributed_to": owner, "establish": false, "falsifier": "", "links": [],
        "basis": [candidate_id]});
    let (status, made_lesson) = post("/api/entries", Some(&lesson)).await;
    assert_eq!(status, 200, "{made_lesson}");
    assert_eq!(made_lesson["standing"]["stands"], false, "{made_lesson}");
    assert_eq!(
        made_lesson["basis"].as_array().unwrap().len(),
        1,
        "{made_lesson}"
    );
    let lesson_id = made_lesson["entry"].as_str().unwrap().to_owned();
    let derive = json!({"attributed_to": owner, "from": candidate_id,
                        "because": "the measured rule supports the lesson"});
    let (status, derived) = post(
        &format!("/api/entries/{lesson_id}/derive-from"),
        Some(&derive),
    )
    .await;
    assert_eq!(status, 200, "{derived}");
    assert_eq!(derived["entry"], lesson_id, "{derived}");
    assert_eq!(derived["from"], json!([candidate_id]), "{derived}");
    assert!(
        derived["act"].as_str().unwrap().starts_with("opr-"),
        "{derived}"
    );
    let draw = json!({"attributed_to": owner, "draws_on": lesson_id,
                      "role": "reference", "label": "The lesson",
                      "because": "the rule uses the lesson as a reference"});
    let (status, drawn) = post(&format!("/api/entries/{candidate_id}/draw-on"), Some(&draw)).await;
    assert_eq!(status, 200, "{drawn}");
    assert_eq!(drawn["draws_on"], lesson_id, "{drawn}");
    assert_eq!(drawn["role"], "reference", "{drawn}");
    let support = json!({"attributed_to": owner, "supports": candidate_id,
                         "because": "the lesson supports the rule"});
    let (status, supported) =
        post(&format!("/api/entries/{lesson_id}/support"), Some(&support)).await;
    assert_eq!(status, 200, "{supported}");
    assert_eq!(supported["supports"], candidate_id, "{supported}");
    assert_eq!(supported["sets_aside"], Value::Null, "{supported}");
    let dispute = json!({"attributed_to": owner,
                         "because": "the measurements do not support this rule",
                         "evidence": [lesson_id]});
    let (status, disputed) = post(
        &format!("/api/entries/{candidate_id}/dispute"),
        Some(&dispute),
    )
    .await;
    assert_eq!(status, 200, "{disputed}");
    let dispute_id = disputed["disputed"].as_str().unwrap().to_owned();
    assert_eq!(disputed["entry"], candidate_id, "{disputed}");
    assert!(
        disputed["standing"]["incoming"]["disputes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|id| id == &dispute_id),
        "{disputed}"
    );
    let (status, disputes) = get(&format!("/api/governance/disputes?entry={candidate_id}")).await;
    assert_eq!(status, 200, "{disputes}");
    assert!(disputes.to_string().contains(&dispute_id), "{disputes}");
    let withdrawal = json!({"attributed_to": owner, "dispute": dispute_id,
                            "because": "the later measurements resolved it"});
    let (status, withdrawn) = post(
        &format!("/api/entries/{candidate_id}/withdraw-challenge"),
        Some(&withdrawal),
    )
    .await;
    assert_eq!(status, 200, "{withdrawn}");
    assert_eq!(withdrawn["entry"], candidate_id, "{withdrawn}");
    assert!(
        withdrawn["withdrawn"].as_str().unwrap().starts_with("ent-"),
        "{withdrawn}"
    );
    let request = json!({"attributed_to": owner,
                         "because": "the measurements now support adoption"});
    let (status, requested) = post(
        &format!("/api/entries/{candidate_id}/request-adoption"),
        Some(&request),
    )
    .await;
    assert_eq!(status, 200, "{requested}");
    assert_eq!(requested["entry"], candidate_id, "{requested}");
    assert_eq!(requested["status"], "adoption_requested", "{requested}");
    let placement = json!({"attributed_to": owner, "where": owner,
                           "delivery": "conditional", "when": "when this owner works",
                           "because": "applies to the owner"});
    let (status, placed) = post(
        &format!("/api/entries/{candidate_id}/place"),
        Some(&placement),
    )
    .await;
    assert_eq!(status, 200, "{placed}");
    assert_eq!(placed["where"], owner, "{placed}");
    assert_eq!(placed["already"], false, "{placed}");
    let unplacement = json!({"attributed_to": owner, "where": owner,
                             "because": "no longer applies to the owner"});
    let (status, unplaced) = post(
        &format!("/api/entries/{candidate_id}/unplace"),
        Some(&unplacement),
    )
    .await;
    assert_eq!(status, 200, "{unplaced}");
    assert_eq!(unplaced["where"], owner, "{unplaced}");
    assert_eq!(unplaced["ended"].as_array().unwrap().len(), 1, "{unplaced}");
    let (status, read_back) = get(&format!("/api/ladder/items/{}", lesson_id)).await;
    assert_eq!(status, 200, "{read_back}");
    assert_eq!(read_back["id"], lesson_id, "{read_back}");
    assert_eq!(read_back["kind"], "lesson", "{read_back}");

    // The complete material-version workflow used by the editor: a standing edit is proposed,
    // the owner revises and establishes that proposal, another candidate is proposed directly,
    // and an unestablished candidate can be edited in place without conferring standing.
    let edit = json!({"attributed_to": owner, "body": {"text": "Stand after measuring."},
                      "because": "the wording needed its condition"});
    let (status, edited) = post(&format!("/api/entries/{established_id}/edit"), Some(&edit)).await;
    assert_eq!(status, 200, "{edited}");
    assert_eq!(edited["mode"], "proposed", "{edited}");
    let proposed_id = edited["version"].as_str().unwrap().to_owned();
    let revise = json!({"attributed_to": owner,
                        "body": {"text": "Stand after measuring twice."},
                        "because": "the owner accepted a stronger revision"});
    let (status, revised) =
        post(&format!("/api/entries/{proposed_id}/revise"), Some(&revise)).await;
    assert_eq!(status, 200, "{revised}");
    assert_eq!(revised["revision_standing"]["stands"], true, "{revised}");
    let proposal = json!({"attributed_to": owner,
                          "body": {"text": "Stand only after checking."},
                          "because": "an alternative should remain arguable"});
    let (status, proposed) = post(
        &format!("/api/entries/{established_id}/propose-supersession"),
        Some(&proposal),
    )
    .await;
    assert_eq!(status, 200, "{proposed}");
    assert_eq!(proposed["answers_a_request"], false, "{proposed}");
    let candidate_edit = json!({"attributed_to": owner,
                                "body": {"text": "Measurement matters twice."},
                                "because": "clarified before adoption"});
    let (status, candidate_edited) = post(
        &format!("/api/entries/{lesson_id}/edit"),
        Some(&candidate_edit),
    )
    .await;
    assert_eq!(status, 200, "{candidate_edited}");
    assert_eq!(
        candidate_edited["mode"], "replaced-candidate",
        "{candidate_edited}"
    );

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
    let (status, gone) = post(
        &keep,
        Some(&json!({"attributed_to": owner, "remove": true})),
    )
    .await;
    assert_eq!(status, 200, "{gone}");
    assert_eq!(gone["summary"]["source"], "derived", "{gone}");
    let (status, unavailable) = post("/api/ladder/summaries", Some(&json!([1]))).await;
    assert_eq!(status, 503, "{unavailable}");

    // A native manual session is an agent, not the owner. Its adoptable proposals reach Needs You;
    // the owner's six generic entry decisions stay entirely inside this Python-free front.
    // Session creation follows Python's separate door rule: it names no Brain in the header (the
    // optional Brain belongs in the body). The record reads above do name the served Brain.
    let session_headers = format!("X-Mentis-Client: 1\r\nAuthorization: Bearer {TOKEN}\r\n");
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
        assert!(
            needs_you.to_string().contains(entry),
            "{entry}: {needs_you}"
        );
    }

    // The entry door's refusals, with no Python: who may confer standing, whose lines only their
    // own operations write, an act nobody declares, and a body that does not say it is JSON.
    let (status, joined) = post(
        &format!("/api/conversations/{conversation}/participants"),
        Some(&json!({"alias": "@other", "author": owner})),
    )
    .await;
    assert_eq!(status, 200, "{joined}");
    let other = joined["participant"].as_str().unwrap().to_owned();
    let refused_acts = [
        (
            &proposed[0],
            "place",
            json!({"attributed_to": other, "where": owner, "because": "b"}),
            "only the owner may place",
        ),
        (
            &conversation,
            "revise",
            json!({"attributed_to": owner, "body": {"name": "X"}, "because": "b"}),
            "a conversation's next version is its new name",
        ),
        (
            &conversation,
            "propose-supersession",
            json!({"attributed_to": owner, "body": {"name": "X"}, "because": "b"}),
            "a conversation's next version is its new name",
        ),
        (
            &other,
            "propose-supersession",
            json!({"attributed_to": owner, "body": {"alias": "@beta"}, "because": "b"}),
            "a participant's next version is its new name",
        ),
        (
            &proposed[0],
            "propose-supersession",
            json!({"attributed_to": owner, "body": {"text": "t"}, "also_replaces": [other]}),
            "a participant's next version is its new name",
        ),
        (
            &proposed[0],
            "frobnicate",
            json!({"attributed_to": owner}),
            "no such act 'frobnicate'",
        ),
    ];
    for (entry, act, body, words) in refused_acts {
        let path = format!("/api/entries/{entry}/{act}");
        let (status, refused) = post(&path, Some(&body)).await;
        assert_eq!(status, 200, "{path}: {refused}");
        assert!(
            refused["error"]
                .as_str()
                .is_some_and(|error| error.starts_with(words)),
            "{path}: {refused}"
        );
        assert!(
            refused["act"] == act || act == "frobnicate",
            "{path}: {refused}"
        );
    }
    // `send` names JSON for any body, so the request that does not is written here.
    let text = format!(
        "POST /api/entries HTTP/1.1\r\nHost: {address}\r\n{signed}Content-Type: text/plain\r\n\
         Content-Length: 2\r\nConnection: close\r\n\r\n{{}}"
    );
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream.write_all(text.as_bytes()).await.unwrap();
    let mut answered = Vec::new();
    stream.read_to_end(&mut answered).await.unwrap();
    let answered = String::from_utf8_lossy(&answered);
    assert!(
        answered.starts_with("HTTP/1.1 415")
            && answered.contains("a JSON route takes Content-Type: application/json"),
        "{answered}"
    );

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
    assert!(
        declined["declined"]
            .as_array()
            .is_some_and(|rows| !rows.is_empty()),
        "{declined}"
    );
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
    let (status, refused) = send(address, "POST", &path, Some(&body), &worker_headers).await;
    assert_eq!(status, 403, "{refused}");

    // The Python-attached route must still exercise the native adopt/decline implementation even
    // when the broad governance family is not opted in. This is the production configuration
    // whose Python whole-history path took 46 seconds on TEST. Keep a genuinely unsupported
    // edited-wording adoption on the compatibility server.
    let mut compat_entries = Vec::new();
    for (key, text) in [
        ("npgov-compat-native", "native on the compatibility route"),
        ("npgov-compat-decline", "decline on the compatibility route"),
        ("npgov-compat-edited", "edited wording stays compatible"),
    ] {
        let (status, answer) = propose(key, text).await;
        assert_eq!(status, 200, "{answer}");
        compat_entries.push(answer["entry"].as_str().unwrap().to_owned());
    }
    serving.abort();
    let _ = serving.await;
    unsafe { std::env::remove_var("MENTIS_RUST_WRITES") };

    let entry_posts = Arc::new(AtomicUsize::new(0));
    let upstream = compatibility_server(entry_posts.clone()).await;
    let reader = front::brain::open::<front::brain::Opener>(&root).unwrap();
    let running = front::start_with(
        Config {
            brain: root.clone(),
            workspace: dir,
            host: "127.0.0.1".into(),
            port: 0,
            upstream,
            dist,
            route_table: Some(repo_root().join("crates/mentis-server/route-table.default.json")),
            secret: "governance-front-compat".into(),
            drain_limit: Duration::from_secs(2),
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

    let (path, body) = owner_act(&compat_entries[0], "adopt", json!({}));
    let (status, adopted) = tokio::time::timeout(
        Duration::from_secs(2),
        send(address, "POST", &path, Some(&body), &signed),
    )
    .await
    .expect("a TEST-sized adoption has a two-second ceiling");
    assert_eq!(status, 200, "{adopted}");
    assert_eq!(adopted["standing"]["stands"], true, "{adopted}");
    assert_eq!(entry_posts.load(Ordering::SeqCst), 0, "{adopted}");

    let (path, body) = owner_act(&compat_entries[1], "decline", json!({}));
    let (status, declined) = tokio::time::timeout(
        Duration::from_secs(2),
        send(address, "POST", &path, Some(&body), &signed),
    )
    .await
    .expect("a TEST-sized decline has a two-second ceiling");
    assert_eq!(status, 200, "{declined}");
    assert!(
        declined["declined"]
            .as_array()
            .is_some_and(|links| !links.is_empty()),
        "{declined}"
    );
    assert_eq!(entry_posts.load(Ordering::SeqCst), 0, "{declined}");

    let (path, body) = owner_act(
        &compat_entries[2],
        "adopt",
        json!({"body": {"text": "edited by the classic route"}}),
    );
    let (status, compatible) = send(address, "POST", &path, Some(&body), &signed).await;
    assert_eq!(status, 200, "{compatible}");
    assert_eq!(compatible["compat"], "python", "{compatible}");
    assert_eq!(entry_posts.load(Ordering::SeqCst), 1, "{compatible}");

    serving.abort();
}

//! The owner's Conversation work on a Brain made without Python, over HTTP (npconv): the Brain
//! `mentis brain create` makes, served by the Python-free route table with the owner signed in by
//! a bearer session, opens a Conversation, renames it, archives and unarchives it, trashes and
//! restores it, opens a Topic and posts in it. No Python runs here at all: the upstream is a closed
//! port, so anything forwarded would fail.

use std::path::{Path, PathBuf};
use std::time::Duration;

use mentis_record::{Flow, Param, ReadClass, RecordReader};
use mentis_server::front::{self, Config};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const TOKEN: &str = "conversation-front-owner-token";

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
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

/// A signed-in owner's POST of `body` under the declared `ctype`, if any.
async fn declared(
    address: std::net::SocketAddr,
    path: &str,
    ctype: Option<&str>,
    body: &str,
) -> (u16, Value) {
    let ctype = ctype.map_or(String::new(), |c| {
        format!(
            "Content-Type: {c}
"
        )
    });
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream
        .write_all(
            format!(
                "POST {path} HTTP/1.1
Host: {address}
X-Mentis-Client: 1
                 Authorization: Bearer {TOKEN}
{ctype}Content-Length: {}
                 Connection: close

{body}",
                body.len()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.unwrap();
    let text = String::from_utf8(response).unwrap();
    let (head, answer) = text
        .split_once(
            "

",
        )
        .unwrap();
    (
        head.split_whitespace().nth(1).unwrap().parse().unwrap(),
        serde_json::from_str(answer).unwrap_or(Value::Null),
    )
}

/// How many entries the record holds.
fn entries(reader: &dyn RecordReader) -> i64 {
    let mut scope = reader.read_scope(ReadClass::Foreground).unwrap();
    let mut last = 0;
    scope
        .query("SELECT max(rowid) FROM entry", &[], &mut |row| {
            last = row.value(0)?.integer().unwrap_or(0);
            Ok(Flow::Stop)
        })
        .unwrap();
    last
}

/// The Conversation as `GET /fluid/api/conversations?ids=` reads it now.
async fn listed(address: std::net::SocketAddr, cid: &str) -> Value {
    let (status, got) = send(
        address,
        "GET",
        &format!("/fluid/api/conversations?ids={cid}"),
        None,
    )
    .await;
    assert_eq!(status, 200, "{got}");
    got["conversations"][0].clone()
}

/// Whether the record links this Turn to this Topic (`about-topic`).
fn filed(reader: &dyn RecordReader, turn: &str, topic: &str) -> bool {
    let mut scope = reader.read_scope(ReadClass::Foreground).unwrap();
    let mut found = false;
    scope
        .query(
            "SELECT 1 FROM entry WHERE link_from = ?1 AND link_relation = 'about-topic' \
             AND link_to = ?2",
            &[Param::Text(turn), Param::Text(topic)],
            &mut |_| {
                found = true;
                Ok(Flow::Stop)
            },
        )
        .unwrap();
    found
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_brain_made_without_python_manages_its_conversations() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("conversation-front-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let root = dir.join("brain");
    // what `mentis brain create` does
    mentis_record::Brain::create(&root).unwrap();
    let (owner, welcome) = mentis_install::initialize_new_brain(&root).unwrap();
    let dist = dir.join("dist");
    std::fs::create_dir_all(&dist).unwrap();
    std::fs::write(dist.join("index.html"), "<index>").unwrap();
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
    let running = front::start_with(
        Config {
            brain: root.clone(),
            workspace: dir.clone(),
            host: "127.0.0.1".into(),
            port: 0,
            upstream: "127.0.0.1:9".parse().unwrap(),
            dist,
            route_table: Some(repo_root().join("crates/mentis-server/route-table.no-python.json")),
            secret: "conversation-front".into(),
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
    let serving = tokio::spawn(running.serve());

    // Open one, as Quiet's store does: 201, the change cursor, and the Conversation as the list
    // reads it. The same key again is the same Conversation.
    let open = json!({"author": owner, "name": "Planning", "op": "open-planning"});
    let (status, opened) = send(address, "POST", "/fluid/api/conversations", Some(&open)).await;
    assert_eq!(status, 201, "{opened}");
    assert_eq!(opened["provisional"], false, "{opened}");
    assert!(opened["cursor"].is_string(), "{opened}");
    let cid = opened["conversation"].as_str().unwrap().to_owned();
    assert_eq!(
        opened["projection"],
        listed(address, &cid).await,
        "{opened}"
    );
    assert_eq!(opened["projection"]["name"], "Planning", "{opened}");
    let (status, again) = send(address, "POST", "/fluid/api/conversations", Some(&open)).await;
    assert_eq!((status, &again["replayed"]), (200, &json!(true)), "{again}");
    assert_eq!(again["conversation"], cid.as_str());

    // Opened without a name: provisional until named.
    let (status, unnamed) = send(
        address,
        "POST",
        "/fluid/api/conversations",
        Some(&json!({"author": owner})),
    )
    .await;
    assert_eq!(status, 201, "{unnamed}");
    assert_eq!(unnamed["provisional"], true, "{unnamed}");
    assert!(
        unnamed["name"].as_str().unwrap().starts_with("Unnamed "),
        "{unnamed}"
    );

    // Rename.
    let (status, renamed) = send(
        address,
        "POST",
        &format!("/fluid/api/conversations/{cid}/name"),
        Some(&json!({"author": owner, "name": "Launch plan", "op": "rename-1"})),
    )
    .await;
    assert_eq!(status, 200, "{renamed}");
    assert_eq!(renamed["was"], "Planning", "{renamed}");
    assert_eq!(renamed["projection"]["name"], "Launch plan", "{renamed}");
    assert_eq!(renamed["projection"], listed(address, &cid).await);

    // Archive, unarchive, Trash, restore: each answered with where it is listed now.
    for (verb, state, was) in [
        ("archive", "archived", "active"),
        ("unarchive", "active", "archived"),
        ("trash", "trashed", "active"),
        ("restore", "active", "trashed"),
    ] {
        let (status, changed) = send(
            address,
            "POST",
            &format!("/fluid/api/conversations/{cid}/{verb}"),
            Some(&json!({"author": owner})),
        )
        .await;
        assert_eq!(status, 200, "{verb}: {changed}");
        assert_eq!(
            (&changed["state"], &changed["was"]),
            (&json!(state), &json!(was))
        );
        assert!(
            changed["act"].as_str().unwrap().starts_with("opr-"),
            "{changed}"
        );
        assert_eq!(changed["projection"], listed(address, &cid).await, "{verb}");
    }
    let (status, refused) = send(
        address,
        "POST",
        &format!("/fluid/api/conversations/{cid}/restore"),
        Some(&json!({"author": owner})),
    )
    .await;
    assert_eq!(status, 422, "{refused}");
    assert_eq!(refused["refused"], true, "{refused}");

    // Production's door opens one too, and the owner takes part.
    let (status, made) = send(
        address,
        "POST",
        "/api/conversations",
        Some(&json!({"name": "From the API", "author": owner})),
    )
    .await;
    assert_eq!(status, 200, "{made}");
    assert_eq!(made["name"], "From the API", "{made}");

    // The composer's new Topic, keyed; then a post filed under it.
    let topic_ask = json!({"name": "Milestones", "author": owner, "op": "topic-1"});
    let topics = format!("/api/conversations/{cid}/topics");
    let (status, topic) = send(address, "POST", &topics, Some(&topic_ask)).await;
    assert_eq!(status, 200, "{topic}");
    let tid = topic["topic"].as_str().unwrap().to_owned();
    let (status, again) = send(address, "POST", &topics, Some(&topic_ask)).await;
    assert_eq!((status, &again["topic"]), (200, &json!(tid)), "{again}");
    assert_eq!(again["replayed"], true, "{again}");

    let post = json!({"conversation": cid, "author": owner, "text": "First milestone is set.",
        "parts": [{"type": "text", "text": "First milestone is set."}], "addressed_to": [],
        "topics": [tid], "because": null, "action": "record-only", "op": "post-1"});
    let (status, posted) = send(address, "POST", "/fluid/api/posts", Some(&post)).await;
    assert_eq!(status, 200, "{posted}");
    let turn = posted["post"]
        .as_str()
        .or_else(|| posted["turn"].as_str())
        .unwrap_or_else(|| panic!("the post's id: {posted}"))
        .to_owned();
    assert!(
        filed(reader.as_ref(), &turn, &tid),
        "filed under the Topic: {posted}"
    );

    // A Conversation with posts and no work in flight goes to Trash and back natively.
    for verb in ["trash", "restore"] {
        let (status, changed) = send(
            address,
            "POST",
            &format!("/fluid/api/conversations/{cid}/{verb}"),
            Some(&json!({"author": owner})),
        )
        .await;
        assert_eq!(status, 200, "{verb}: {changed}");
    }
    // Members: the post included in another Conversation, answered with it as it now reads; then
    // the inclusion ended.
    let (_, other) = send(
        address,
        "POST",
        "/fluid/api/conversations",
        Some(&json!({"author": owner, "name": "Elsewhere"})),
    )
    .await;
    let elsewhere = other["conversation"].as_str().unwrap().to_owned();
    let members = format!("/fluid/api/conversations/{elsewhere}/members");
    let (status, included) = send(
        address,
        "POST",
        &members,
        Some(&json!({"author": owner, "add": [turn], "op": "members-1"})),
    )
    .await;
    assert_eq!(status, 200, "{included}");
    assert_eq!(included["added"][0]["already"], false, "{included}");
    assert_eq!(
        included["projection"],
        listed(address, &elsewhere).await,
        "{included}"
    );
    let (status, read) = send(
        address,
        "GET",
        &format!("/fluid/api/posts?ids={turn}"),
        None,
    )
    .await;
    assert_eq!(status, 200, "{read}");
    assert_eq!(included["posts"], read["posts"], "{included}");
    let (status, ended) = send(
        address,
        "POST",
        &members,
        Some(&json!({"author": owner, "end": [turn]})),
    )
    .await;
    assert_eq!(status, 200, "{ended}");
    assert_eq!(ended["ended"][0]["post"], turn.as_str(), "{ended}");
    let (status, none) = send(
        address,
        "POST",
        &members,
        Some(&json!({"author": owner, "end": [turn]})),
    )
    .await;
    assert_eq!(status, 422, "{none}");

    // Group: a new Conversation holding the post, keyed; then a post in it.
    let grouping = json!({"author": owner, "posts": [turn], "name": "Grouped", "op": "group-1"});
    let (status, grouped) = send(
        address,
        "POST",
        "/fluid/api/conversations/group",
        Some(&grouping),
    )
    .await;
    assert_eq!(status, 201, "{grouped}");
    let gid = grouped["conversation"].as_str().unwrap().to_owned();
    assert_eq!(grouped["included"][0]["home"], cid.as_str(), "{grouped}");
    assert_eq!(
        grouped["projection"],
        listed(address, &gid).await,
        "{grouped}"
    );
    let (status, again) = send(
        address,
        "POST",
        "/fluid/api/conversations/group",
        Some(&grouping),
    )
    .await;
    assert_eq!(
        (status, &again["conversation"]),
        (200, &json!(gid)),
        "{again}"
    );
    let note = json!({"conversation": gid, "author": owner, "text": "Grouped for review.",
        "parts": [{"type": "text", "text": "Grouped for review."}], "addressed_to": [],
        "topics": [], "because": null, "action": "record-only", "op": "post-2"});
    let (status, posted) = send(address, "POST", "/fluid/api/posts", Some(&note)).await;
    assert_eq!(status, 200, "{posted}");

    // Python's refusal of a body not declared as JSON, on every Conversation command door; a
    // Fluid door answers Fluid's 400 to a declared body that is no JSON object. Nothing written.
    let before = entries(reader.as_ref());
    let wrong_type = json!({"error": "a JSON route takes Content-Type: application/json",
        "kind": "PermissionError"});
    let mut doors = vec![
        "/fluid/api/conversations".to_owned(),
        "/fluid/api/conversations/group".to_owned(),
        "/api/conversations".to_owned(),
        topics.clone(),
    ];
    doors.extend(
        [
            "name",
            "members",
            "archive",
            "unarchive",
            "trash",
            "restore",
        ]
        .map(|verb| format!("/fluid/api/conversations/{cid}/{verb}")),
    );
    let body = json!({"author": owner, "name": "Not declared"}).to_string();
    for door in &doors {
        for ctype in [Some("text/plain"), None] {
            let (status, refused) = declared(address, door, ctype, &body).await;
            assert_eq!((status, &refused), (415, &wrong_type), "{door} {ctype:?}");
        }
    }
    let (status, refused) = declared(
        address,
        "/fluid/api/conversations",
        Some("application/json"),
        "[1]",
    )
    .await;
    assert_eq!(
        (status, refused),
        (
            400,
            json!({"error": "the body is a JSON object", "kind": "BadRequest"})
        )
    );
    let (status, refused) = declared(
        address,
        "/fluid/api/conversations",
        Some("application/json"),
        "{nope",
    )
    .await;
    assert_eq!(
        (status, &refused["kind"]),
        (400, &json!("BadRequest")),
        "{refused}"
    );
    // Production's door takes an empty body as `{}`, as Python does.
    let (status, nameless) = declared(address, "/api/conversations", None, "").await;
    assert_eq!(
        (status, nameless),
        (200, json!({"error": "a conversation needs a name"}))
    );
    assert_eq!(entries(reader.as_ref()), before, "a refusal wrote");

    // The Welcome Conversation is still there, untouched.
    assert_eq!(listed(address, &welcome).await["id"], welcome.as_str());

    serving.abort();
}

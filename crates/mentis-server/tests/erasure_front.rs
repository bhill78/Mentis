//! The owner's permanent deletion of a Conversation on a Brain made without Python, over HTTP
//! (nperase): the Brain `mentis brain create` makes, served by the Python-free route table with the
//! owner signed in by a bearer session, as Quiet's Danger Zone does it -- whether deletion is
//! offered, the impact read from Trash, the deletion presenting its token, the physical cleanup
//! after the answer, the tombstone, Finish cleanup -- then what the guarantees say: nothing can be
//! added to it, it can't be restored, its words are found nowhere and are in no database file. No
//! Python runs here at all: the upstream is a closed port, so anything forwarded would fail.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use mentis_server::conversation_erasure::Committing;
use mentis_record::{ReadClass, ReadScope, RecordError, RecordReader};
use mentis_server::front::{self, Config};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const TOKEN: &str = "erasure-front-owner-token";
const SECRET: &str = "ERASEMEq8zz secret words";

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

/// A POST with its body and declared type as given.
async fn raw(
    address: std::net::SocketAddr,
    path: &str,
    content_type: &str,
    body: &str,
) -> (u16, Value) {
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream
        .write_all(
            format!(
                "POST {path} HTTP/1.1\r\nHost: {address}\r\nX-Mentis-Client: 1\r\n\
                 Authorization: Bearer {TOKEN}\r\nContent-Type: {content_type}\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.unwrap();
    let text = String::from_utf8_lossy(&response).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
    (status, serde_json::from_str(body).unwrap_or(Value::Null))
}

/// The record with the work keeper's reads failing, so a model built before stays as it stood.
struct Stuck<'a>(&'a dyn RecordReader);

impl RecordReader for Stuck<'_> {
    fn read_scope(&self, class: ReadClass) -> Result<Box<dyn ReadScope>, RecordError> {
        match class {
            ReadClass::Maintenance => Err(RecordError::Sqlite {
                detail: "forced".into(),
            }),
            class => self.0.read_scope(class),
        }
    }

    fn corpus_id(&self) -> &str {
        self.0.corpus_id()
    }
}

/// Every file of the Brain and its siblings that holds these words (`erasure_files.rs`'s scan).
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
async fn a_brain_made_without_python_permanently_deletes_a_conversation() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("erasure-front-{}", std::process::id()));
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
    let corpus = mentis_record::RecordReader::corpus_id(&*reader).to_owned();
    let running = front::start_with(
        Config {
            brain: root.clone(),
            workspace: dir.clone(),
            host: "127.0.0.1".into(),
            port: 0,
            upstream: "127.0.0.1:9".parse().unwrap(),
            dist,
            route_table: Some(repo_root().join("crates/mentis-server/route-table.no-python.json")),
            secret: "erasure-front".into(),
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

    // Offered here.
    let (status, offered) = send(address, "GET", "/fluid/api/conversation-deletion", None).await;
    assert_eq!(
        (status, &offered["available"]),
        (200, &json!(true)),
        "{offered}"
    );

    // A Conversation with a Topic and posts in it.
    let open = json!({"author": owner, "name": "Private notes", "op": "open-private"});
    let (status, opened) = send(address, "POST", "/fluid/api/conversations", Some(&open)).await;
    assert_eq!(status, 201, "{opened}");
    let cid = opened["conversation"].as_str().unwrap().to_owned();
    let topics = format!("/api/conversations/{cid}/topics");
    let (status, topic) = send(
        address,
        "POST",
        &topics,
        Some(&json!({"name": "Hidden topic", "author": owner, "op": "topic-1"})),
    )
    .await;
    assert_eq!(status, 200, "{topic}");
    let tid = topic["topic"].as_str().unwrap().to_owned();
    for (n, text) in [SECRET, "a second post"].into_iter().enumerate() {
        let post = json!({"conversation": cid, "author": owner, "text": text,
            "parts": [{"type": "text", "text": text}], "addressed_to": [],
            "topics": [tid], "because": null, "action": "record-only", "op": format!("post-{n}")});
        let (status, posted) = send(address, "POST", "/fluid/api/posts", Some(&post)).await;
        assert_eq!(status, 200, "{posted}");
    }

    // The impact is read from Trash only.
    let impact_path = format!("/fluid/api/conversations/{cid}/deletion-impact");
    let (status, refused) = send(address, "GET", &impact_path, None).await;
    assert_eq!(
        (status, &refused["code"]),
        (409, &json!("not-in-trash")),
        "{refused}"
    );
    let (status, _) = send(
        address,
        "POST",
        &format!("/fluid/api/conversations/{cid}/trash"),
        Some(&json!({"author": owner})),
    )
    .await;
    assert_eq!(status, 200);
    let (status, impact) = send(address, "GET", &impact_path, None).await;
    assert_eq!(status, 200, "{impact}");
    assert_eq!(impact["counts"]["posts"], 2, "{impact}");
    assert_eq!(impact["counts"]["topics"], 1, "{impact}");
    let token = impact["token"].as_str().unwrap().to_owned();

    // A body Python's door refuses is refused in its words, never forwarded (no Python here).
    for verb in ["delete", "cleanup"] {
        let path = format!("/fluid/api/conversations/{cid}/{verb}");
        for (content_type, body, status, said) in [
            (
                "text/plain",
                "{}",
                415,
                "a JSON route takes Content-Type: application/json",
            ),
            ("application/json", "{not json", 400, "the body is not JSON"),
            ("application/json", "[1]", 400, "the body is a JSON object"),
        ] {
            let (got, answer) = raw(address, &path, content_type, body).await;
            assert_eq!(
                (got, &answer["error"]),
                (status, &json!(said)),
                "{verb} {body}: {answer}"
            );
        }
    }

    // the current work as it stands before the deletion, held to be asked of afterwards
    let before_it = mentis_ops::current_work::CurrentWork::new();
    before_it.set_projector(mentis_server::work_items::KeptItems::new(root.clone()));
    before_it.refresh(&*reader).unwrap();

    // A deletion presenting another impact is refused; the impact read now deletes.
    let delete = format!("/fluid/api/conversations/{cid}/delete");
    let (status, refused) = send(
        address,
        "POST",
        &delete,
        Some(&json!({"author": owner, "token": "an older impact"})),
    )
    .await;
    assert_eq!(
        (status, &refused["code"]),
        (409, &json!("impact-changed")),
        "{refused}"
    );
    // Quiet keeps asking whether anything moved while the deletion commits (the ledger line is
    // written first, so reads are refused until the commit): every pulse is answered.
    let (_, before) = send(address, "GET", "/api/pulse", None).await;
    let held = before["token"].as_str().unwrap();
    let held = held.split_once('/').unwrap().0.to_owned();
    let done = Arc::new(AtomicBool::new(false));
    let pulses: Vec<_> = (0..2)
        .map(|_| {
            let (done, path) = (done.clone(), format!("/api/pulse?since={held}"));
            tokio::spawn(async move {
                let mut asked = 0;
                while !done.load(Ordering::SeqCst) {
                    let (status, pulse) = send(address, "GET", &path, None).await;
                    assert_eq!(status, 200, "pulse during the deletion: {pulse}");
                    assert!(!pulse.to_string().contains("ERASEMEq8zz"), "{pulse}");
                    asked += 1;
                }
                asked
            })
        })
        .collect();
    // and so is the Conversation's work, which Quiet reads for it
    let works: Vec<_> = (0..2)
        .map(|_| {
            let (done, path) = (done.clone(), format!("/api/work?conversation={cid}"));
            tokio::spawn(async move {
                while !done.load(Ordering::SeqCst) {
                    let (status, work) = send(address, "GET", &path, None).await;
                    assert_eq!(status, 200, "work during the deletion: {work}");
                    assert!(!work.to_string().contains("ERASEMEq8zz"), "{work}");
                }
            })
        })
        .collect();
    let (status, deleted) = send(
        address,
        "POST",
        &delete,
        Some(&json!({"author": owner, "token": token})),
    )
    .await;
    done.store(true, Ordering::SeqCst);
    let (status_after, work) =
        send(address, "GET", &format!("/api/work?conversation={cid}"), None).await;
    assert_eq!(status_after, 200, "work after the deletion: {work}");
    for work in works {
        work.await.unwrap();
    }
    for pulse in pulses {
        pulse.await.unwrap();
    }
    assert_eq!(status, 200, "{deleted}");
    assert_eq!(deleted["deleted"], true, "{deleted}");
    assert_eq!(
        deleted["physical_cleanup"]["status"], "pending",
        "{deleted}"
    );
    assert!(deleted["cursor"].is_string(), "{deleted}");
    assert!(deleted["erased_rows"].as_u64().unwrap() > 0, "{deleted}");

    // A model brought up to before the deletion still holds what was erased: where it can't be
    // brought past it, it is not answered from, though a model merely behind would be.
    let work_of = format!("conversation={cid}");
    let stuck = Stuck(&*reader);
    assert_eq!(
        mentis_server::handlers::work::work_json(&stuck, &before_it, &root, &work_of),
        None
    );
    assert!(
        mentis_server::handlers::work::work_json(&*reader, &before_it, &root, &work_of).is_some()
    );

    // Physical cleanup runs once after the answer; its outcome is the tombstone's.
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
    assert_eq!(tomb["name"], "Deleted conversation", "{tomb}");
    let (status, gone) = send(
        address,
        "GET",
        "/fluid/api/conversations?state=deleted",
        None,
    )
    .await;
    assert_eq!(status, 200, "{gone}");
    assert!(
        gone["conversations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["id"] == cid.as_str()),
        "{gone}"
    );

    // Finish cleanup, again: recorded and verified.
    let (status, finished) = send(
        address,
        "POST",
        &format!("/fluid/api/conversations/{cid}/cleanup"),
        Some(&json!({"author": owner})),
    )
    .await;
    assert_eq!(status, 200, "{finished}");
    assert_eq!(
        finished["physical_cleanup"]["status"], "completed",
        "{finished}"
    );

    // The same deletion again answers what it did; another is refused.
    let (status, replay) = send(
        address,
        "POST",
        &delete,
        Some(&json!({"author": owner, "token": token})),
    )
    .await;
    assert_eq!(
        (status, &replay["replayed"]),
        (200, &json!(true)),
        "{replay}"
    );
    let (status, refused) = send(
        address,
        "POST",
        &delete,
        Some(&json!({"author": owner, "token": "other"})),
    )
    .await;
    assert_eq!(
        (status, &refused["code"]),
        (409, &json!("conversation-deleted")),
        "{refused}"
    );

    // Nothing comes back: no restore, no post, no read of its words.
    let (status, restored) = send(
        address,
        "POST",
        &format!("/fluid/api/conversations/{cid}/restore"),
        Some(&json!({"author": owner})),
    )
    .await;
    assert_ne!(status, 200, "{restored}");
    let post = json!({"conversation": cid, "author": owner, "text": "back again",
        "parts": [{"type": "text", "text": "back again"}], "addressed_to": [],
        "because": null, "action": "record-only", "op": "post-after"});
    let (status, refused) = send(address, "POST", "/fluid/api/posts", Some(&post)).await;
    assert_eq!(status, 409, "{refused}");
    let (_, found) = send(address, "GET", "/api/references?q=ERASEMEq8zz", None).await;
    assert!(!found.to_string().contains("ERASEMEq8zz"), "{found}");
    let (status, still) = send(address, "GET", &tomb_path, None).await;
    assert_eq!(status, 200);
    assert_eq!(still["counts"]["posts"], 2, "{still}");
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

    // What Quiet asks of the deleted Conversation once Danger Zone has answered, and the lists
    // that walk past it: each answers, as a placeholder, without a word of what was there.
    for path in [
        format!("/api/conversations/{cid}?fields=name,participants,topics"),
        format!("/api/conversations/{cid}?window=20&replies=20&batch=30"),
        format!("/api/conversations/{cid}"),
        format!("/fluid/api/latest?conversation={cid}&limit=1&agent_work=1"),
        format!("/api/work?conversation={cid}"),
        format!("/fluid/api/topics?conversation={cid}"),
        "/fluid/api/latest?limit=40&agent_work=1".to_owned(),
        "/fluid/api/topics".to_owned(),
        "/api/pulse".to_owned(),
    ] {
        let (status, read) = send(address, "GET", &path, None).await;
        assert_eq!(status, 200, "{path}: {read}");
        for words in [
            "ERASEMEq8zz",
            "a second post",
            "Hidden topic",
            "Private notes",
        ] {
            assert!(!read.to_string().contains(words), "{path}: {read}");
        }
    }
    let (_, named) = send(
        address,
        "GET",
        &format!("/api/conversations/{cid}?fields=name"),
        None,
    )
    .await;
    assert_eq!(named["name"], "Deleted conversation", "{named}");
    let (_, latest) = send(
        address,
        "GET",
        &format!("/fluid/api/latest?conversation={cid}&limit=20"),
        None,
    )
    .await;
    let posts: Vec<&str> = latest["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["id"].as_str().unwrap())
        .collect();
    assert_eq!(posts.len(), 2, "{latest}");
    let (status, held) = send(
        address,
        "GET",
        &format!("/fluid/api/posts?ids={}", posts.join(",")),
        None,
    )
    .await;
    assert_eq!(status, 200, "{held}");
    for post in held["posts"].as_array().unwrap() {
        assert_eq!(
            (&post["erased"], &post["parts"]),
            (&json!(true), &json!([])),
            "{held}"
        );
    }

    // THE TWO REFUSALS TOLD APART. The ledger lists a deletion this Brain does not hold: as while
    // one commits, and as on a Brain restored from before it.
    let (status, now) = send(address, "GET", "/api/pulse", None).await;
    assert_eq!(status, 200, "{now}");
    let durable = now["token"].as_str().unwrap().split_once('/').unwrap().0;
    let ledger = mentis_record::ledger_path(&root);
    let committed = std::fs::read_to_string(&ledger).unwrap();
    let unheld = format!(
        "{{\"corpus_id\": \"{corpus}\", \"conversation\": \"{welcome}\", \
         \"deletion\": \"opr-000000000001\", \"erase_set\": \"opr-000000000001.json\"}}\n"
    );
    // while a deletion is committing: the pulse answers the caller's own token as unchanged, with
    // nothing of what moved, and every other read stays refused
    let committing = Committing::begin(&root);
    std::fs::write(&ledger, format!("{committed}{unheld}")).unwrap();
    mentis_record::ledger_touched();
    let since_now = format!("/api/pulse?since={durable}");
    for (path, told) in [
        ("/api/pulse?since=1.0.0", "1.0.0"),
        (since_now.as_str(), durable),
        ("/api/pulse", ""),
    ] {
        let (status, pulse) = send(address, "GET", path, None).await;
        assert_eq!(status, 200, "{path}: {pulse}");
        assert_eq!(
            pulse["token"].as_str().unwrap().split_once('/').unwrap().0,
            told,
            "{path}: {pulse}"
        );
        assert!(pulse.get("moved").is_none(), "{path}: {pulse}");
    }
    let (status, other) = send(address, "GET", "/fluid/api/topics", None).await;
    assert!(status >= 500, "{status} {other}");
    // the Conversation's work is asked meanwhile: answered once the commit is over and the ledger
    // is as the Brain holds it
    let waiting = {
        let path = format!("/api/work?conversation={welcome}");
        tokio::spawn(async move { send(address, "GET", &path, None).await })
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!waiting.is_finished(), "answered over the ledger gate");
    // long enough for the work's keeper to have met the gate too
    tokio::time::sleep(Duration::from_millis(5200)).await;
    std::fs::write(&ledger, &committed).unwrap();
    mentis_record::ledger_touched();
    drop(committing);
    let (status, work) = waiting.await.unwrap();
    assert_eq!(status, 200, "{work}");
    std::fs::write(&ledger, format!("{committed}{unheld}")).unwrap();
    mentis_record::ledger_touched();
    // no deletion committing and the ledger still lists it: refused, the pulse too
    for path in [
        "/api/pulse?since=1.0.0",
        "/api/pulse",
        "/fluid/api/topics",
        "/api/work",
    ] {
        let (status, refused) = send(address, "GET", path, None).await;
        assert!(status >= 500, "{path}: {status} {refused}");
    }
    // the ledger as the Brain holds it: read again
    std::fs::write(&ledger, committed).unwrap();
    mentis_record::ledger_touched();
    let (status, pulse) = send(address, "GET", "/api/pulse?since=1.0.0", None).await;
    assert_eq!(status, 200, "{pulse}");
    assert!(pulse.get("moved").is_some(), "{pulse}");

    serving.abort();
    // In no file of the Brain or beside it.
    assert_eq!(holds(&root, "ERASEMEq8zz"), Vec::<PathBuf>::new());
}

//! `GET /api/artifacts/<ref>[?describe=1]` on the Python-free front.
//!
//! 1. Python's answers, byte for byte (`Date` aside): one seeded Brain (`compose_side.py`:
//!    held images, text, markdown, HTML, PDF, binary; purged, missing, corrupt; acquired Source
//!    material; a deleted Turn's attachment; not an artifact; unknown), each ref asked of Python's
//!    own `_Handler._artifact` and of the front with the no-Python route table, with and without
//!    `?describe=1`, and with a worker's grant.
//! 2. A Brain made as `mentis brain create` makes it, with no Python anywhere: the owner stages a
//!    picture, posts it, and the page reads it back by the Admission the post names.

#[path = "../../mentis-rules/tests/support/mod.rs"]
mod support;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use mentis_record::{Brain, BrainOpener, Flow, ReadClass, RecordReader};
use mentis_server::front::{self, Config};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn side() -> PathBuf {
    repo_root().join("crates/mentis-server/tests/support/compose_side.py")
}

fn python(args: &[&str]) -> Vec<u8> {
    let done = support::python().args(args).output().expect("Python starts");
    assert!(
        done.status.success(),
        "Python: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    done.stdout
}

fn trusted_local(root: &Path) {
    let credential = root.parent().unwrap().join(format!(
        "{}.owner-auth.json",
        root.file_name().unwrap().to_string_lossy()
    ));
    std::fs::write(
        credential,
        r#"{"format":1,"install":"native","mode":"trusted-local","sessions":[]}"#,
    )
    .unwrap();
}

/// The front with the no-Python route table, and nothing upstream.
async fn front_on(root: &Path, reader: Arc<dyn RecordReader>) -> (SocketAddr, String) {
    let dist = root.parent().unwrap().join("dist");
    std::fs::create_dir_all(&dist).unwrap();
    trusted_local(root);
    let brain = front::brain::key(root, &*reader).unwrap().unwrap();
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = Config {
        brain: root.to_path_buf(),
        workspace: root.to_path_buf(),
        host: "127.0.0.1".into(),
        port: 0,
        upstream: upstream.local_addr().unwrap(),
        dist,
        route_table: Some(repo_root().join("crates/mentis-server/route-table.no-python.json")),
        secret: "artifact-serve-test".into(),
        drain_limit: Duration::from_secs(2),
        mars: vec!["no-mars-here".into()],
        lanes: None,
        public_origin: None,
    };
    let running = front::start_with(config, reader).await.unwrap();
    let address = running.address;
    tokio::spawn(running.serve());
    let (mirror, _) = tokio::time::timeout(Duration::from_secs(1), upstream.accept())
        .await
        .unwrap()
        .unwrap();
    drop(mirror);
    (address, brain)
}

/// One request; the whole answer as sent.
async fn raw(address: SocketAddr, method: &str, target: &str, headers: &str, body: &[u8]) -> Vec<u8> {
    let mut stream = TcpStream::connect(address).await.unwrap();
    let length = if body.is_empty() && method == "GET" {
        String::new()
    } else {
        format!("Content-Length: {}\r\n", body.len())
    };
    let head = format!(
        "{method} {target} HTTP/1.1\r\nHost: {address}\r\n{headers}{length}Connection: close\r\n\r\n"
    );
    stream.write_all(head.as_bytes()).await.unwrap();
    stream.write_all(body).await.unwrap();
    stream.shutdown().await.unwrap();
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).await.unwrap();
    answer
}

/// The answer without its `Date` line, which says when, not what.
fn dateless(answer: &[u8]) -> Vec<u8> {
    let end = answer
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .unwrap_or_else(|| panic!("no head in {:?}", String::from_utf8_lossy(answer)))
        + 4;
    let head = String::from_utf8(answer[..end].to_vec()).expect("an ASCII head");
    let mut out: Vec<u8> = head
        .split("\r\n")
        .filter(|line| !line.starts_with("Date: "))
        .collect::<Vec<_>>()
        .join("\r\n")
        .into_bytes();
    out.extend_from_slice(&answer[end..]);
    out
}

fn split(answer: &[u8]) -> (u16, String, Vec<u8>) {
    let end = answer
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .unwrap_or_else(|| panic!("no head in {:?}", String::from_utf8_lossy(answer)))
        + 4;
    let head = String::from_utf8(answer[..end].to_vec()).unwrap();
    let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
    (status, head, answer[end..].to_vec())
}

#[tokio::test(flavor = "multi_thread")]
async fn every_artifact_answer_is_python_s_byte_for_byte() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("artifact-serve-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let root = dir.join("brain");
    python(&[
        "-c",
        "import sys\nfrom mentis.api import create_corpus\ncreate_corpus(sys.argv[1]).close()",
        root.to_str().unwrap(),
    ]);
    let side = side();
    let ids: Value = serde_json::from_slice(&python(&[
        side.to_str().unwrap(),
        "seed",
        root.to_str().unwrap(),
    ]))
    .unwrap();

    let mut refs: Vec<String> = ids
        .as_object()
        .unwrap()
        .values()
        .filter_map(Value::as_str)
        .filter(|id| id.starts_with("adm-"))
        .map(str::to_owned)
        .collect();
    refs.sort();
    refs.dedup();
    assert!(refs.len() >= 20, "{refs:?}");
    let named = ids["named"].as_str().unwrap();
    let mut cases: Vec<(String, Vec<(String, String)>)> = Vec::new();
    for reference in refs
        .iter()
        .map(String::as_str)
        .chain([ids["owner"].as_str().unwrap(), ids["c1"].as_str().unwrap(), "adm-000000000000", ""])
    {
        for query in ["", "?describe=1", "?x=1&describe=1", "?describe=10"] {
            cases.push((format!("/api/artifacts/{reference}{query}"), Vec::new()));
        }
    }
    // Quoted, as a page may send it; and a worker's grant, refused before anything is read.
    let quoted = format!("/api/artifacts/%61{}", &named[1..]);
    cases.push((quoted.clone(), Vec::new()));
    cases.push((format!("{quoted}?describe=1"), Vec::new()));
    for target in [format!("/api/artifacts/{named}"), format!("/api/artifacts/{named}?describe=1")] {
        cases.push((target, vec![("X-Mentis-Worker".into(), "a-grant".into())]));
    }

    let cases_file = dir.join("cases.json");
    let listed: Vec<Value> = cases
        .iter()
        .map(|(target, headers)| json!({"target": target, "headers": headers}))
        .collect();
    std::fs::write(&cases_file, serde_json::to_vec(&listed).unwrap()).unwrap();
    let theirs: Vec<String> = serde_json::from_slice(&python(&[
        side.to_str().unwrap(),
        "serve",
        root.to_str().unwrap(),
        cases_file.to_str().unwrap(),
    ]))
    .unwrap();
    assert_eq!(theirs.len(), cases.len());

    let reader: Arc<dyn RecordReader> = Arc::new(Brain::open(&root).unwrap());
    let (address, _) = front_on(&root, reader).await;
    let mut states = std::collections::BTreeSet::new();
    for ((target, headers), theirs) in cases.iter().zip(&theirs) {
        let theirs = base64::engine::general_purpose::STANDARD
            .decode(theirs)
            .unwrap();
        let sent: String = headers
            .iter()
            .map(|(name, value)| format!("{name}: {value}\r\n"))
            .collect();
        let ours = raw(address, "GET", target, &sent, b"").await;
        assert_eq!(
            String::from_utf8_lossy(&dateless(&ours)),
            String::from_utf8_lossy(&dateless(&theirs)),
            "{target} {headers:?}"
        );
        assert_eq!(dateless(&ours), dateless(&theirs), "{target}: the bytes");
        let (_, head, _) = split(&ours);
        if let Some(line) = head.lines().find(|l| l.starts_with("X-Mentis-Artifact-State: ")) {
            states.insert(line.to_owned());
        }
    }
    // A returned SVG is the picture it is, and a hostile one is still sandboxed: opened by its URL
    // it runs no script and loads nothing, in an opaque origin.
    for (key, content_type, view) in [
        ("svg", "image/svg+xml", "image"),
        ("svg_unclaimed", "image/svg+xml", "image"),
        ("svg_as_text", "text/plain; charset=utf-8", "text"),
    ] {
        let target = format!("/api/artifacts/{}", ids[key].as_str().unwrap());
        let (status, head, body) = split(&raw(address, "GET", &target, "", b"").await);
        assert_eq!(status, 200, "{key}: {head}");
        for line in [
            format!("Content-Type: {content_type}"),
            format!("X-Mentis-Artifact-View: {view}"),
            "X-Content-Type-Options: nosniff".to_owned(),
            "Content-Security-Policy: sandbox; default-src 'none'; img-src data:; style-src 'unsafe-inline'"
                .to_owned(),
            "Cross-Origin-Resource-Policy: same-origin".to_owned(),
        ] {
            assert!(head.lines().any(|l| l == line), "{key}: no {line:?} in {head}");
        }
        assert!(body.windows(4).any(|w| w == b"<svg"), "{key}: the bytes, unchanged");
        let (_, _, described) = split(&raw(address, "GET", &format!("{target}?describe=1"), "", b"").await);
        let described: Value = serde_json::from_slice(&described).unwrap();
        assert_eq!(described["treatment"]["view"], view, "{key}: {described}");
    }

    // Every answer the route has was asked for.
    for state in [
        "held",
        "held-but-missing",
        "held-but-corrupt",
        "purged",
        "unknown",
        "not-an-artifact",
    ] {
        assert!(
            states.contains(&format!("X-Mentis-Artifact-State: {state}")),
            "{state} never asked: {states:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_brain_made_without_python_serves_what_the_owner_attached() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("artifact-serve-fresh-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let root = dir.join("brain");
    // what `mentis brain create` does
    Brain::create(&root).unwrap();
    let (owner, welcome) = mentis_install::initialize_new_brain(&root).unwrap();
    let reader = front::brain::open::<front::brain::Opener>(&root).unwrap();
    let (address, brain) = front_on(&root, reader).await;

    // The composer stages a picture.
    let picture: Vec<u8> = [b"\x89PNG\r\n\x1a\n".as_slice(), b"a picture of the plan"].concat();
    let staged = raw(
        address,
        "POST",
        "/api/artifacts",
        &format!("X-Mentis-Brain: {brain}\r\nX-Mentis-Upload: 1\r\nContent-Type: image/png\r\n"),
        &picture,
    )
    .await;
    let (status, _, body) = split(&staged);
    let staged: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(status, 200, "{staged}");
    let reference = staged["staged"].as_str().unwrap();

    // ...and posts it.
    let post = json!({
        "author": owner, "conversation": welcome, "action": "record-only",
        "parts": [{"type": "file", "ref": reference, "media_type": "image/png", "alt": "plan \"v2\".png"}],
        "text": "the plan", "addressed_to": [], "topics": [], "because": null, "dispatch": [],
        "op": "attach-plan",
    })
    .to_string();
    let posted = raw(
        address,
        "POST",
        "/fluid/api/posts",
        &format!(
            "X-Mentis-Client: 1\r\nX-Mentis-Brain: {brain}\r\nContent-Type: application/json\r\n"
        ),
        post.as_bytes(),
    )
    .await;
    let (status, _, body) = split(&posted);
    let posted: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(status, 200, "{posted}");
    let turn = posted["post"].as_str().unwrap().to_owned();

    // The Turn names its Admission, as the page reads it.
    let record = Brain::open(&root).unwrap();
    let mut scope = record.read_scope(ReadClass::Foreground).unwrap();
    let mut body = String::new();
    scope
        .query(
            "SELECT body FROM entry WHERE id = ?1",
            &[mentis_record::Param::Text(&turn)],
            &mut |row| {
                body = row.value(0)?.text().unwrap_or_default().to_owned();
                Ok(Flow::Stop)
            },
        )
        .unwrap();
    drop(scope);
    let body: Value = serde_json::from_str(&body).unwrap();
    let admission = body["parts"][0]["ref"].as_str().unwrap().to_owned();
    assert!(admission.starts_with("adm-"), "{body}");

    // The picture, verified, with every protection.
    let (status, head, bytes) = split(&raw(address, "GET", &format!("/api/artifacts/{admission}"), "", b"").await);
    assert_eq!(status, 200, "{head}");
    assert_eq!(bytes, picture);
    for line in [
        "Content-Type: image/png",
        "X-Content-Type-Options: nosniff",
        "Cross-Origin-Resource-Policy: same-origin",
        "X-Mentis-Artifact-State: held",
        "X-Mentis-Artifact-View: image",
        "Cache-Control: private, max-age=3600",
        "Content-Disposition: inline; filename=\"plan v2.png\"",
    ] {
        assert!(head.contains(line), "{line} in {head}");
    }
    assert!(!head.contains("Access-Control-Allow-Origin"), "{head}");

    // What stands behind it, without the bytes, for the composer to reuse.
    let (status, _, body) = split(
        &raw(address, "GET", &format!("/api/artifacts/{admission}?describe=1"), "", b"").await,
    );
    let described: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(status, 200);
    assert_eq!(described["state"], "held", "{described}");
    assert_eq!(described["treatment"]["view"], "image", "{described}");
    assert_eq!(described["size"], picture.len(), "{described}");
    assert!(described.get("source").is_none(), "{described}");

    // A worker's grant is refused; a ref nobody holds is unknown; a Turn is not an artifact.
    let (status, head, _) = split(
        &raw(address, "GET", &format!("/api/artifacts/{admission}"), "X-Mentis-Worker: g\r\n", b"").await,
    );
    assert_eq!(status, 403, "{head}");
    let (status, _, _) = split(&raw(address, "GET", "/api/artifacts/adm-000000000000", "", b"").await);
    assert_eq!(status, 404);
    let (status, _, _) = split(&raw(address, "GET", &format!("/api/artifacts/{turn}"), "", b"").await);
    assert_eq!(status, 409);

    // The result's freshness, by its launch reference (`/fluid/api/result-ref`): the post, and the
    // file it carries, read through the owner's door of the same Python-free front.
    for (reference, kind) in [(turn.as_str(), "post"), (admission.as_str(), "file")] {
        let (status, head, body) = split(
            &raw(address, "GET", &format!("/fluid/api/result-ref?ref={reference}"), "X-Mentis-Client: 1\r\n", b"")
                .await,
        );
        let read: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(status, 200, "{head}{read}");
        assert_eq!(read["inspection"]["type"], kind, "{read}");
        assert_eq!(read["inspection"]["available"], true, "{read}");
        assert_eq!(
            format!("{}@{}", read["brain"]["corpus_id"].as_str().unwrap(), read["brain"]["instance"].as_str().unwrap()),
            brain
        );
        assert!(read["cursor"].is_string(), "{read}");
    }
    let (status, _, _) = split(&raw(address, "GET", "/fluid/api/result-ref?ref=a,b", "X-Mentis-Client: 1\r\n", b"").await);
    assert_eq!(status, 400);
}

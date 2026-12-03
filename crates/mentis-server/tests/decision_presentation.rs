#[path = "../../mentis-rules/tests/support/mod.rs"]
mod support;

use std::path::PathBuf;
use std::sync::OnceLock;

use mentis_record::{Brain, BrainOpener};
use mentis_server::worker_reads::{Read, read};
use serde_json::Value;

fn fixture() -> &'static Value {
    static FIXTURE: OnceLock<Value> = OnceLock::new();
    FIXTURE.get_or_init(|| {
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("decision-front-{}", std::process::id()));
        assert!(!root.exists());
        let done = support::python()
            .arg(
                support::repo_root()
                    .join("crates/mentis-ops/tests/support/decision_presentation_side.py"),
            )
            .arg(root)
            .output()
            .unwrap();
        assert!(
            done.status.success(),
            "{}",
            String::from_utf8_lossy(&done.stderr)
        );
        let fixture: Value = serde_json::from_slice(&done.stdout).unwrap();
        eprintln!("Python oracle: {}", fixture["oracle"]);
        fixture
    })
}

#[test]
fn worker_form_and_turn_reads_preserve_question_identity_metadata_and_answers() {
    let mut native = 0;
    let mut forwarded = 0;
    for case in fixture()["scenarios"].as_array().unwrap() {
        let reader = Brain::open(std::path::Path::new(case["brain"].as_str().unwrap())).unwrap();
        for expected in case["worker_answers"].as_array().unwrap() {
            match read(
                expected["op"].as_str().unwrap(),
                expected["args"].as_object().unwrap(),
                &reader,
                0.0,
            ) {
                Read::Body(bytes) => {
                    assert_eq!(case["native"], true, "an unclassified record must forward");
                    assert_eq!(
                        serde_json::from_slice::<Value>(&bytes).unwrap(),
                        expected["answer"],
                        "{} {}",
                        case["name"],
                        expected["args"]
                    );
                    native += 1;
                }
                Read::NotOwned => {
                    assert_eq!(
                        case["native"], false,
                        "unexpected forward {} {}",
                        case["name"], expected["args"]
                    );
                    forwarded += 1;
                }
                other => panic!("{other:?} {} {}", case["name"], expected["args"]),
            }
        }
    }
    assert!(
        native >= 14 && forwarded == 6,
        "{native} native, {forwarded} forwarded"
    );
    eprintln!("worker presentation seam: {native} native, {forwarded} forwarded");
}

#[tokio::test]
async fn grouped_list_and_inspection_are_answered_without_python() {
    use mentis_server::front::{self, Config};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    let root = PathBuf::from(fixture()["scenarios"][0]["brain"].as_str().unwrap());
    let reader = Brain::open(&root).unwrap();
    let upstream = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let address = upstream.local_addr().unwrap();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = asked.clone();
    let upstream_task = tokio::spawn(async move {
        loop {
            let (mut stream, _) = upstream.accept().await.unwrap();
            let mut got = vec![];
            loop {
                let mut buf = [0u8; 8192];
                let n = stream.read(&mut buf).await.unwrap();
                if n == 0 {
                    break;
                }
                got.extend_from_slice(&buf[..n]);
                if got.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            let text = String::from_utf8(got).unwrap();
            if !text.starts_with("GET /private/") {
                seen.lock().unwrap().push(text);
            }
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 17\r\nConnection: close\r\n\r\n{\"from\":\"python\"}").await.unwrap();
        }
    });
    let running = front::start_with(
        Config {
            brain: root.clone(),
            workspace: root.clone(),
            host: "127.0.0.1".into(),
            port: 0,
            upstream: address,
            dist: root.join("no-ui"),
            route_table: None,
            secret: "presentation-fixture".into(),
            drain_limit: Duration::from_secs(1),
            mars: vec!["no-mars-here".into()],
            lanes: None,
            public_origin: None,
        },
        Arc::new(reader),
    )
    .await
    .unwrap();
    let address = running.address;
    let server = tokio::spawn(running.serve());
    // The grouped list is answered here, each question's whole state with it (M5, lane m5ui),
    // and so is inspecting a request: one the record can't name is said in its row, as Python's
    // `inspect.about` says it (lane npactivity).
    for path in [
        "/fluid/api/needs-you/items",
        "/fluid/api/needs-you/about?ids=opr-unknown",
    ] {
        let mut stream = TcpStream::connect(address).await.unwrap();
        stream
            .write_all(
                format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nX-Mentis-Client: 1\r\nConnection: close\r\n\r\n")
                    .as_bytes(),
            )
            .await
            .unwrap();
        let mut answer = vec![];
        tokio::time::timeout(Duration::from_secs(10), stream.read_to_end(&mut answer))
            .await
            .unwrap()
            .unwrap();
        let text = String::from_utf8_lossy(&answer);
        assert!(text.starts_with("HTTP/1.1 200 "), "{path}: {text}");
        let body = &text[text.find("\r\n\r\n").unwrap() + 4..];
        let said: Value = serde_json::from_str(body).unwrap();
        if path.ends_with("/items") {
            assert_eq!(said["key"], "needs-you:items", "{body}");
            assert_eq!(
                said["items"][0]["questions"].as_array().map(Vec::len),
                Some(2),
                "{body}"
            );
        } else {
            assert_eq!(
                said["about"],
                serde_json::json!([{"id": "opr-unknown", "error": "the record holds no such act"}]),
                "{body}"
            );
        }
    }
    assert!(asked.lock().unwrap().is_empty(), "{:?}", asked.lock().unwrap());
    upstream_task.abort();
    server.abort();
    assert!(server.await.unwrap_err().is_cancelled());
}

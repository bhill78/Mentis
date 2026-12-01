//! `POST /api/artifacts` on the Python-free front: the staging answer is Python's for the same
//! bytes and claim, its refusals are Python's, and a post naming what was staged records the
//! part's fields in the order the composer sent them, as a submission of its own.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use mentis_record::{Brain, BrainOpener, Flow, ReadClass, RecordReader};
use mentis_server::front::{self, Config};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn python(args: &[&str]) -> Vec<u8> {
    let exe =
        std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON names the oracle");
    let fixtures =
        PathBuf::from(std::env::var_os("MENTIS_R1_FIXTURES").expect("MENTIS_R1_FIXTURES"));
    let done = Command::new(exe)
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .env("MENTIS_FLUID_DIST", fixtures.join("py-b8e324c/apps/fluid-web/dist"))
        .args(args)
        .output()
        .unwrap();
    assert!(
        done.status.success(),
        "Python: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    done.stdout
}

fn created(root: &Path) {
    python(&[
        "-c",
        "import sys\nfrom mentis.api import create_corpus\ncreate_corpus(sys.argv[1]).close()",
        root.to_str().unwrap(),
    ]);
}

async fn front_on(root: &Path) -> (SocketAddr, String) {
    std::fs::create_dir_all(root.join("dist")).unwrap();
    let credential = root.parent().unwrap().join(format!(
        "{}.owner-auth.json",
        root.file_name().unwrap().to_string_lossy()
    ));
    std::fs::write(
        credential,
        r#"{"format":1,"install":"native","mode":"trusted-local","sessions":[]}"#,
    )
    .unwrap();
    let reader = Brain::open(root).unwrap();
    let brain = front::brain::key(root, &reader).unwrap().unwrap();
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = Config {
        brain: root.to_path_buf(),
        workspace: root.to_path_buf(),
        host: "127.0.0.1".into(),
        port: 0,
        upstream: upstream.local_addr().unwrap(),
        dist: root.join("dist"),
        route_table: Some(repo_root().join("crates/mentis-server/route-table.no-python.json")),
        secret: "artifact-stage-test".into(),
        drain_limit: Duration::from_secs(2),
        mars: vec!["no-mars-here".into()],
        lanes: None,
        public_origin: None,
    };
    let running = front::start_with(config, Arc::new(reader)).await.unwrap();
    let address = running.address;
    tokio::spawn(running.serve());
    let (mirror, _) = tokio::time::timeout(Duration::from_secs(1), upstream.accept())
        .await
        .unwrap()
        .unwrap();
    drop(mirror);
    (address, brain)
}

/// One request with these header lines and this body: its status, headers and JSON answer.
async fn send(
    address: SocketAddr,
    path: &str,
    headers: &str,
    body: &[u8],
    declared: Option<u64>,
) -> (u16, String, Value) {
    let mut stream = TcpStream::connect(address).await.unwrap();
    let length = declared.unwrap_or(body.len() as u64);
    let head = format!(
        "POST {path} HTTP/1.1\r\nHost: {address}\r\n{headers}Content-Length: {length}\r\n\
         Connection: close\r\n\r\n"
    );
    stream.write_all(head.as_bytes()).await.unwrap();
    stream.write_all(body).await.unwrap();
    stream.shutdown().await.unwrap();
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).await.unwrap();
    let split = answer
        .windows(4)
        .position(|part| part == b"\r\n\r\n")
        .unwrap()
        + 4;
    let (head, body) = answer.split_at(split);
    let head = String::from_utf8(head.to_vec()).unwrap();
    let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
    (status, head, serde_json::from_slice(body).unwrap())
}

fn bytes(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn staged_bytes_answer_as_python_s_and_become_a_submission_when_posted() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("artifact-stage-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (theirs, ours) = (dir.join("python"), dir.join("rust"));
    created(&theirs);
    created(&ours);
    let script = repo_root().join("crates/mentis-server/tests/support/agent_post_side.py");
    let ids: Value = serde_json::from_slice(&python(&[
        script.to_str().unwrap(),
        "seed",
        ours.to_str().unwrap(),
    ]))
    .unwrap();
    let staged: Vec<Value> = serde_json::from_slice(&python(&[
        script.to_str().unwrap(),
        "stage",
        theirs.to_str().unwrap(),
    ]))
    .unwrap();
    let (address, brain) = front_on(&ours).await;
    let client = format!("X-Mentis-Brain: {brain}\r\nX-Mentis-Upload: 1\r\n");
    for one in &staged {
        let claim = one["claim"]
            .as_str()
            .map_or_else(String::new, |claim| format!("Content-Type: {claim}\r\n"));
        let data = bytes(one["hex"].as_str().unwrap());
        let (status, head, answer) = send(
            address,
            "/api/artifacts",
            &format!("{client}{claim}"),
            &data,
            None,
        )
        .await;
        assert_eq!(status, 200, "{answer}");
        let theirs: Value = serde_json::from_str(one["answer"].as_str().unwrap()).unwrap();
        assert_eq!(answer, theirs, "claim {}", one["claim"]);
        for header in [
            "X-Content-Type-Options: nosniff",
            "Content-Security-Policy: sandbox; default-src 'none'; img-src data:; \
             style-src 'unsafe-inline'",
            "Cross-Origin-Resource-Policy: same-origin",
            "Referrer-Policy: no-referrer",
            "Cache-Control: no-store",
        ] {
            assert!(head.contains(header), "{head}");
        }
    }
    // A second crossing of held bytes is not a new blob.
    let data = bytes(staged[0]["hex"].as_str().unwrap());
    let (status, _, again) = send(address, "/api/artifacts", &client, &data, None).await;
    assert_eq!((status, &again["new_blob"]), (200, &json!(false)));

    let refused = [
        (
            format!("X-Mentis-Brain: {brain}\r\n"),
            None,
            400,
            "missing X-Mentis-Upload",
        ),
        (
            format!("{client}X-Mentis-Worker: grant\r\n"),
            None,
            403,
            "a worker returns bytes through return_artifact, not here",
        ),
        (
            client.clone(),
            Some(25 * 1024 * 1024 + 1),
            413,
            "26214401 bytes is over the 26214400 cap",
        ),
    ];
    for (headers, declared, status, words) in refused {
        let (got, _, answer) = send(address, "/api/artifacts", &headers, b"x", declared).await;
        assert_eq!((got, answer["error"].as_str()), (status, Some(words)));
    }

    // The composer posts what it staged.
    let first: Value = serde_json::from_str(staged[0]["answer"].as_str().unwrap()).unwrap();
    let reference = first["staged"].as_str().unwrap();
    let body = format!(
        "{{\"author\":{owner},\"conversation\":{conversation},\"action\":\"record-only\",\
         \"parts\":[{{\"type\":\"file\",\"ref\":\"{reference}\",\"media_type\":\"image/png\",\
         \"alt\":\"shot.png\"}}],\"text\":\"\",\"addressed_to\":[],\"topics\":[],\
         \"because\":null,\"dispatch\":[],\"op\":\"attach-1\"}}",
        owner = ids["owner"],
        conversation = ids["c1"],
    );
    let (status, _, posted) = send(
        address,
        "/fluid/api/posts",
        &format!(
            "X-Mentis-Client: 1\r\nX-Mentis-Brain: {brain}\r\nContent-Type: application/json\r\n"
        ),
        body.as_bytes(),
        None,
    )
    .await;
    assert_eq!(status, 200, "{posted}");
    let turn = posted["post"].as_str().unwrap();
    let record = Brain::open(&ours).unwrap();
    let mut scope = record.read_scope(ReadClass::Foreground).unwrap();
    let mut held = String::new();
    scope
        .query(
            "SELECT body FROM entry WHERE id = ?1",
            &[mentis_record::Param::Text(turn)],
            &mut |row| {
                held = row.value(0)?.text().unwrap_or_default().to_owned();
                Ok(Flow::Stop)
            },
        )
        .unwrap();
    // An image, as the bytes themselves say, with the fields where the composer put them.
    assert!(
        held.contains("{\"type\": \"image\", \"ref\": \"adm-")
            && held.contains("\"media_type\": \"image/png\", \"alt\": \"shot.png\"}"),
        "{held}"
    );
    let mut submitted = 0;
    scope
        .query(
            "SELECT COUNT(*) FROM operational WHERE turn = ?1 AND act = 'artifact-submitted'",
            &[mentis_record::Param::Text(turn)],
            &mut |row| {
                submitted = row.value(0)?.integer().unwrap_or(0);
                Ok(Flow::Stop)
            },
        )
        .unwrap();
    assert_eq!(submitted, 1);
}

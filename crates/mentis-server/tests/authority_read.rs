//! `GET /api/authority` through the real front (batch E, E-1): what an owner may grant a Work --
//! the organising set and each governed operation with what it allows -- answered by the front
//! with either route table, Python attached or not, behind the API door (the client header).
//! Quiet offers exactly these, so the owner can grant a Work `initiate_release` (and any governed
//! operation added later) in the browser. Mechanical `submit_job` offloading is not governed.

#[path = "../../mentis-rules/tests/support/mod.rs"]
mod support;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use mentis_record::{Brain, RecordReader};
use mentis_server::front::{self, Config};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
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

/// The front with `table`, and an upstream that answers nothing.
async fn front_on(root: &Path, reader: Arc<dyn RecordReader>, table: &str) -> SocketAddr {
    let dist = root.parent().unwrap().join("dist");
    std::fs::create_dir_all(&dist).unwrap();
    trusted_local(root);
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = Config {
        brain: root.to_path_buf(),
        workspace: root.to_path_buf(),
        host: "127.0.0.1".into(),
        port: 0,
        upstream: upstream.local_addr().unwrap(),
        dist,
        route_table: Some(repo_root().join("crates/mentis-server").join(table)),
        secret: "authority-read-test".into(),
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
    address
}

async fn get(address: SocketAddr, target: &str, headers: &str) -> (u16, Vec<u8>) {
    let mut stream = TcpStream::connect(address).await.unwrap();
    let head = format!(
        "GET {target} HTTP/1.1\r\nHost: {address}\r\n{headers}Connection: close\r\n\r\n"
    );
    stream.write_all(head.as_bytes()).await.unwrap();
    stream.shutdown().await.unwrap();
    let mut answer = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), stream.read_to_end(&mut answer))
        .await
        .expect("the front answers without Python")
        .unwrap();
    let end = answer
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .unwrap_or_else(|| panic!("no head in {:?}", String::from_utf8_lossy(&answer)))
        + 4;
    let head = String::from_utf8(answer[..end].to_vec()).unwrap();
    let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
    (status, answer[end..].to_vec())
}

#[tokio::test(flavor = "multi_thread")]
async fn the_owner_is_told_what_a_work_may_be_granted_with_either_route_table() {
    for table in ["route-table.no-python.json", "route-table.default.json"] {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "authority-read-{}-{}",
            table.trim_end_matches(".json"),
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let root = dir.join("brain");
        Brain::create(&root).unwrap();
        mentis_install::initialize_new_brain(&root).unwrap();
        let reader = front::brain::open::<front::brain::Opener>(&root).unwrap();
        let address = front_on(&root, reader, table).await;

        let (status, body) = get(address, "/api/authority", "X-Mentis-Client: 1\r\n").await;
        let said: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(status, 200, "{table}: {said}");
        let organising: Vec<&str> = said["organising"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert_eq!(
            organising,
            [
                "open_topic",
                "open_conversation",
                "summon_participant",
                "propose_material",
                "respond",
                "write_source",
                "coordinate"
            ],
            "{table}"
        );
        let governed = said["governed"].as_array().unwrap();
        let ops: Vec<&str> = governed
            .iter()
            .filter_map(|g| g["operation"].as_str())
            .collect();
        assert_eq!(ops, ["initiate_release"], "{table}");
        for g in governed {
            assert!(!g["name"].as_str().unwrap().is_empty(), "{table}: {g}");
            assert!(g["allows"].as_str().unwrap().len() > 40, "{table}: {g}");
        }

        // The API door: no client header, no answer.
        let (status, _) = get(address, "/api/authority", "").await;
        assert_eq!(status, 403, "{table}: the client header is asked for");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

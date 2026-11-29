use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use mentis_record::{Brain, BrainOpener};
use mentis_server::front::{self, Config};
use serde_json::Value as Json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

fn root() -> PathBuf {
    Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("perspective-front-{}", std::process::id()))
}

fn seed(root: &Path) -> Json {
    let _ = std::fs::remove_dir_all(root);
    let exe = std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON");
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let made = std::process::Command::new(exe)
        .arg(repo.join("crates/mentis-server/tests/support/perspective_read_seed.py"))
        .arg(root)
        .current_dir(&repo)
        .env("PYTHONPATH", &repo)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()
        .unwrap();
    assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
    serde_json::from_slice(&made.stdout).unwrap()
}

async fn front(root: &Path) -> SocketAddr {
    std::fs::create_dir_all(root.join("dist")).unwrap();
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = Config {
        brain: root.to_path_buf(), host: "127.0.0.1".into(), port: 0,
        upstream: upstream.local_addr().unwrap(), dist: root.join("dist"), route_table: None,
        secret: "perspective-front-test".into(), drain_limit: Duration::from_secs(2),
        mars: vec!["no-mars-here".into()], lanes: None, public_origin: None,
    };
    let reader = Brain::open(root).unwrap();
    let running = front::start_with(config, Arc::new(reader)).await.unwrap();
    let address = running.address;
    tokio::spawn(running.serve());
    let (mirror, _) = tokio::time::timeout(Duration::from_secs(1), upstream.accept())
        .await.unwrap().unwrap();
    drop(mirror);
    address
}

async fn get(address: SocketAddr, path: &str) -> (u16, Json) {
    let mut stream = TcpStream::connect(address).await.unwrap();
    let request = format!("GET {path} HTTP/1.1\r\nHost: {}\r\nX-Mentis-Client: 1\r\nConnection: close\r\n\r\n", address);
    stream.write_all(request.as_bytes()).await.unwrap();
    stream.shutdown().await.unwrap();
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).await.unwrap();
    let (head, body) = answer.split_at(answer.windows(4).position(|part| part == b"\r\n\r\n").unwrap() + 4);
    let status = std::str::from_utf8(head).unwrap().lines().next().unwrap()
        .split_whitespace().nth(1).unwrap().parse().unwrap();
    (status, serde_json::from_slice(body).unwrap())
}

#[tokio::test(flavor = "multi_thread")]
async fn perspective_listing_detail_history_and_summary_freshness_stay_in_rust() {
    let root = root();
    let fixture = seed(&root);
    let address = front(&root).await;
    let mid = fixture["magnet"].as_str().unwrap();
    let ordinary = fixture["ordinary"].as_str().unwrap();
    let standing = fixture["standing"].as_str().unwrap();

    let (status, listing) = get(address, &format!("/fluid/api/magnets/{mid}/perspectives?limit=1")).await;
    assert_eq!(status, 200, "{listing}");
    assert_eq!(listing, fixture["expected"]["listing"]);
    assert_eq!(listing["perspectives"].as_array().unwrap().len(), 1);
    assert!(listing["next"].is_string(), "{listing}");
    assert_eq!(listing["standing"], standing);
    assert_eq!(listing["selected"], ordinary);

    let (status, detail) = get(address, &format!("/fluid/api/magnets/{mid}/perspectives/{ordinary}")).await;
    assert_eq!(status, 200, "{detail}");
    assert_eq!(detail, fixture["expected"]["ordinary"]);
    assert_eq!(detail["name"], "Changes");
    assert_eq!(detail["current_question"]["text"], "What changed?");

    let (status, summary) = get(address, &format!("/fluid/api/magnets/{mid}/perspectives/{standing}")).await;
    assert_eq!(status, 200, "{summary}");
    assert_eq!(summary, fixture["expected"]["standing"]);
    assert_eq!(summary["freshness"]["status"], "current", "{summary}");

    let (status, history) = get(address, &format!("/fluid/api/magnets/{mid}/perspectives/{ordinary}/history?limit=2")).await;
    assert_eq!(status, 200, "{history}");
    assert_eq!(history, fixture["expected"]["history"]);
    assert_eq!(history["events"].as_array().unwrap().len(), 2);
    assert!(history["next"].is_string(), "{history}");
}

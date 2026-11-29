//! The launch-selected private hand-off reaches a real MARS process and durably completes a run.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use mentis_record::{Flow, Param, ReadClass, RecordReader};
use mentis_server::front::{self, Config};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const SECRET: &str = "native-dispatch-test-secret";

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn python() -> PathBuf {
    std::env::var_os("MENTIS_PARITY_PYTHON")
        .map(PathBuf::from)
        .expect("MENTIS_PARITY_PYTHON names the oracle")
}

fn seed_brain() -> (PathBuf, Value) {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("native-dispatch-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let made = Command::new(python())
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .arg(repo_root().join("crates/mentis-server/tests/support/native_managed_side.py"))
        .arg(&root)
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    (root, serde_json::from_slice(&made.stdout).unwrap())
}

fn completed(reader: &dyn RecordReader, request: &str) -> Option<String> {
    let mut scope = reader.read_scope(ReadClass::Foreground).ok()?;
    let mut answer = None;
    scope
        .query(
            "SELECT json_extract(r.detail, '$.collected_text') \
             FROM operational s JOIN operational r ON r.caused_by = s.id \
             WHERE s.act = 'execution-started' AND s.caused_by = ?1 \
               AND r.act = 'result-returned' ORDER BY r.seq DESC LIMIT 1",
            &[Param::Text(request)],
            &mut |row| {
                answer = row.value(0)?.text().map(str::to_owned);
                Ok(Flow::Stop)
            },
        )
        .ok()?;
    answer
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn launch_selected_native_dispatch_completes_through_local_mars() {
    let (root, seeded) = seed_brain();
    let request = seeded["request"].as_str().unwrap().to_owned();
    let dist = root.join("dist");
    std::fs::create_dir_all(&dist).unwrap();
    std::fs::write(dist.join("index.html"), "<index>").unwrap();
    let reader = front::brain::open::<front::brain::Opener>(&root).unwrap();

    // This integration-test binary contains one test, so its launch setting cannot race another.
    unsafe { std::env::set_var("MENTIS_DISPATCH", "rust") };
    let running = front::start_with(
        Config {
            brain: root.clone(),
            workspace: root.clone(),
            host: "127.0.0.1".into(),
            port: 0,
            upstream: "127.0.0.1:9".parse().unwrap(),
            dist,
            route_table: None,
            secret: SECRET.into(),
            drain_limit: Duration::from_secs(2),
            mars: vec![
                python().to_string_lossy().into_owned(),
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

    let body = serde_json::json!({"expectation": request}).to_string();
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream
        .write_all(
            format!(
                "POST /private/dispatch HTTP/1.1\r\nHost: 127.0.0.1\r\n\
                 X-Mentis-Boot-Secret: {SECRET}\r\nContent-Type: application/json\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.unwrap();
    assert!(String::from_utf8_lossy(&response).starts_with("HTTP/1.1 202"));

    let deadline = Instant::now() + Duration::from_secs(15);
    let answer = loop {
        if let Some(answer) = completed(reader.as_ref(), &request) {
            break answer;
        }
        assert!(
            Instant::now() < deadline,
            "the native run did not durably complete"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(answer, "native stand-in answer");

    serving.abort();
    drop(reader);
    let _ = std::fs::remove_dir_all(root);
}

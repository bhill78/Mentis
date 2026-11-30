//! A native run whose session was sent Approve All rules is stopped when the owner narrows its
//! consent while it runs, and the same request runs again, once, in a fresh session under the
//! consent now in force (`compiled_runs`). Through a real MARS process and the production
//! hand-off.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use mentis_record::{Flow, Param, ReadClass, RecordReader};
use mentis_server::front::{self, Config};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const SECRET: &str = "native-restart-test-secret";

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn python() -> PathBuf {
    std::env::var_os("MENTIS_PARITY_PYTHON")
        .map(PathBuf::from)
        .expect("MENTIS_PARITY_PYTHON names the oracle")
}

fn side(args: &[&str]) -> Value {
    let made = Command::new(python())
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .arg(repo_root().join("crates/mentis-server/tests/support/native_restart_side.py"))
        .args(args)
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    serde_json::from_slice(&made.stdout).unwrap()
}

/// (id, because, detail) of each act of one kind caused by `cause`, in write order.
fn caused(reader: &dyn RecordReader, act: &str, cause: &str) -> Vec<(String, String, Value)> {
    let mut scope = reader.read_scope(ReadClass::Foreground).unwrap();
    let mut out = Vec::new();
    scope
        .query(
            "SELECT id, because, detail FROM operational WHERE caused_by = ?1 AND act = ?2 \
             ORDER BY seq",
            &[Param::Text(cause), Param::Text(act)],
            &mut |row| {
                out.push((
                    row.value(0)?.text().unwrap_or("").to_owned(),
                    row.value(1)?.text().unwrap_or("").to_owned(),
                    serde_json::from_str(row.value(2)?.text().unwrap_or("null")).unwrap(),
                ));
                Ok(Flow::Continue)
            },
        )
        .unwrap();
    out
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn narrowing_approve_all_stops_the_run_and_restarts_it_once() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("native-restart-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let seeded = side(&["seed", root.to_str().unwrap()]);
    let request = seeded["request"].as_str().unwrap().to_owned();
    let dist = root.join("dist");
    std::fs::create_dir_all(&dist).unwrap();
    std::fs::write(dist.join("index.html"), "<index>").unwrap();
    let credential = root.parent().unwrap().join(format!(
        "{}.owner-auth.json",
        root.file_name().unwrap().to_string_lossy()
    ));
    std::fs::write(&credential, r#"{"format":1,"mode":"trusted-local"}"#).unwrap();
    let prompts = root.join("prompts.jsonl");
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
                    .join("tests/fakes/mars_restart_stand_in.py")
                    .to_string_lossy()
                    .into_owned(),
                "--prompts".into(),
                prompts.to_string_lossy().into_owned(),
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
    assert!(
        String::from_utf8_lossy(&response).starts_with("HTTP/1.1 202"),
        "{}",
        String::from_utf8_lossy(&response)
    );

    until("the first run's prompt", || {
        std::fs::read_to_string(&prompts).is_ok_and(|held| !held.is_empty())
    })
    .await;
    let starts = caused(reader.as_ref(), "execution-started", &request);
    assert_eq!(starts.len(), 1);
    let first = starts[0].0.clone();
    // Still running under Approve All: nothing stops it.
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert!(caused(reader.as_ref(), "execution-restart-asked", &first).is_empty());
    assert!(caused(reader.as_ref(), "delivery-failed", &first).is_empty());

    let narrowed = side(&["narrow", root.to_str().unwrap(), &first]);

    until("the restarted run to end", || {
        caused(reader.as_ref(), "execution-started", &request)
            .get(1)
            .is_some_and(|(start, _, _)| {
                !caused(reader.as_ref(), "result-returned", start).is_empty()
            })
    })
    .await;
    let asked = caused(reader.as_ref(), "execution-restart-asked", &first);
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].2["reason"], "consent-narrowed");
    assert_eq!(asked[0].2["consent_act"], narrowed["act"]);
    assert!(
        asked[0].1.starts_with(
            "the owner narrowed what this run may do without asking (consent now: ask); its \
             session's compiled permission rules are stale"
        ),
        "{}",
        asked[0].1
    );
    assert_eq!(caused(reader.as_ref(), "delivery-failed", &first).len(), 1);
    let restarted = caused(reader.as_ref(), "work-restarted", &request);
    assert_eq!(restarted.len(), 1, "{restarted:?}");
    assert_eq!(restarted[0].2["run"], first.as_str());
    assert_eq!(restarted[0].2["asked"], asked[0].0.as_str());
    let starts = caused(reader.as_ref(), "execution-started", &request);
    assert_eq!(starts.len(), 2);
    assert_eq!(
        starts[1].1,
        format!("restarted fresh after consent narrowed ({})", asked[0].0)
    );
    let told: Vec<String> = std::fs::read_to_string(&prompts)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(told.len(), 2);
    assert!(
        told[1].starts_with(&format!(
            "# Your task\n\nYour previous session of this work was stopped ({}) because the \
             owner narrowed what it may do without asking.",
            restarted[0].0
        )),
        "{}",
        told[1]
    );
    assert!(told[1].contains("end your run with a written report.\n\nDo the long work."));
    // The consent told is the narrowed one: nothing is said to be approved for everything.
    assert!(
        told[1].contains("Run consent (the owner's): "),
        "{}",
        told[1]
    );
    assert!(!told[1].contains("Every operation you ask permission for is approved"));
    assert!(
        told[0].contains("Every operation you ask permission for is approved"),
        "{}",
        told[0]
    );

    // The fresh run's own end restarts nothing.
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert_eq!(caused(reader.as_ref(), "work-restarted", &request).len(), 1);
    assert_eq!(
        caused(reader.as_ref(), "execution-started", &request).len(),
        2
    );

    serving.abort();
    drop(reader);
    let _ = std::fs::remove_dir_all(root);
    let _ = std::fs::remove_file(credential);
}

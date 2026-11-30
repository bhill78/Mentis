//! `POST /api/detached/{op}/report` on a front with no Python behind it: the one-time token is
//! judged, the report and its resumption are recorded, the resumed work is started natively, and
//! the token is spent.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use mentis_record::{Flow, Param, ReadClass, RecordReader};
use mentis_server::front::{self, Config};
use serde_json::Value;

const SECRET: &str = "native-resumption-test-secret";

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
        .join(format!("native-detached-report-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let made = Command::new(python())
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .arg(repo_root().join("crates/mentis-server/tests/support/resumption_side.py"))
        .arg("wiring-armed")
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

/// (id, detail) of each act of one kind caused by `cause`, in write order.
fn caused(reader: &dyn RecordReader, act: &str, cause: &str) -> Vec<(String, Value)> {
    let mut scope = reader.read_scope(ReadClass::Foreground).unwrap();
    let mut out = Vec::new();
    scope
        .query(
            "SELECT id, detail FROM operational WHERE caused_by = ?1 AND act = ?2 ORDER BY seq",
            &[Param::Text(cause), Param::Text(act)],
            &mut |row| {
                out.push((
                    row.value(0)?.text().unwrap_or("").to_owned(),
                    serde_json::from_str(row.value(1)?.text().unwrap_or("null")).unwrap(),
                ));
                Ok(Flow::Continue)
            },
        )
        .unwrap();
    out
}

/// How many runs of this request have ended.
fn ended(reader: &dyn RecordReader, request: &str) -> usize {
    caused(reader, "execution-started", request)
        .iter()
        .filter(|(start, _)| {
            !caused(reader, "result-returned", start).is_empty()
                || !caused(reader, "delivery-failed", start).is_empty()
        })
        .count()
}

/// One report as `tools/report_detached.py` sends it: the answer's status and body.
fn report(front: SocketAddr, operation: &str, token: &str, client: bool) -> (u16, String) {
    let body = serde_json::json!({"token": token, "result": "succeeded",
        "summary": "deployed and healthy", "evidence": ["deploy.log"]})
    .to_string();
    let client = if client { "X-Mentis-Client: 1\r\n" } else { "" };
    let sent = format!(
        "POST /api/detached/{operation}/report HTTP/1.1\r\nHost: {front}\r\n{client}\
         Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let mut stream = TcpStream::connect(front).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    stream.write_all(sent.as_bytes()).unwrap();
    let mut got = String::new();
    stream.read_to_string(&mut got).unwrap();
    let status = got.split(' ').nth(1).unwrap().parse().unwrap();
    let body = got.split_once("\r\n\r\n").map_or("", |(_, body)| body);
    (status, body.to_owned())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_helper_s_report_is_taken_natively_and_resumes_the_work_once() {
    let (root, seeded) = seed_brain();
    let parent = seeded["parent"].as_str().unwrap().to_owned();
    let arm = seeded["arm"].as_str().unwrap().to_owned();
    // The Turn job reads the render bundle from the UI build.
    let dist = PathBuf::from(std::env::var_os("MENTIS_R1_FIXTURES").expect("MENTIS_R1_FIXTURES"))
        .join("py-b8e324c")
        .join("apps")
        .join("fluid-web")
        .join("dist");
    let credential = root.parent().unwrap().join(format!(
        "{}.owner-auth.json",
        root.file_name().unwrap().to_string_lossy()
    ));
    std::fs::write(&credential, r#"{"format":1,"mode":"trusted-local"}"#).unwrap();
    let reader = front::brain::open::<front::brain::Opener>(&root).unwrap();

    // This integration-test binary contains one test, so its launch setting cannot race another.
    unsafe {
        std::env::set_var("MENTIS_DISPATCH", "rust");
        std::env::set_var("MENTIS_RUST_WRITES", "detached_report");
    }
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
    let front = running.address;
    let serving = tokio::spawn(running.serve());

    let send = |operation: String, token: &'static str, client: bool| {
        tokio::task::spawn_blocking(move || report(front, &operation, token, client))
    };
    // Python answers what this front doesn't judge: here there is none, so it is a 502 and
    // nothing is written.
    assert_eq!(send(arm.clone(), "tok-wiring", false).await.unwrap().0, 502);
    let (status, said) = send(arm.clone(), "tok-other", true).await.unwrap();
    assert_eq!(status, 403, "{said}");
    assert!(
        said.contains("no armed operation with this report token"),
        "{said}"
    );
    assert!(caused(reader.as_ref(), "detached-reported", &parent).is_empty());

    let (status, said) = send(arm.clone(), "tok-wiring", true).await.unwrap();
    assert_eq!(status, 200, "{said}");
    let said: Value = serde_json::from_str(&said).unwrap();
    let act = said["resumed"]
        .as_str()
        .expect("the work resumes")
        .to_owned();
    let deadline = Instant::now() + Duration::from_secs(30);
    while ended(reader.as_ref(), &parent) < 2 {
        assert!(
            Instant::now() < deadline,
            "the work did not run again: resumptions {:?}, starts {:?}",
            caused(reader.as_ref(), "work-resumed", &parent),
            caused(reader.as_ref(), "execution-started", &parent),
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let (status, said) = send(arm.clone(), "tok-wiring", true).await.unwrap();
    assert_eq!(status, 403, "{said}");
    assert!(said.contains("the token is spent"), "{said}");
    tokio::time::sleep(Duration::from_millis(750)).await;
    let resumed = caused(reader.as_ref(), "work-resumed", &parent);
    assert_eq!(resumed.len(), 1, "resumed once: {resumed:?}");
    assert_eq!(resumed[0].0, act);
    assert_eq!(
        caused(reader.as_ref(), "detached-reported", &parent).len(),
        1
    );
    let starts = caused(reader.as_ref(), "execution-started", &parent);
    assert_eq!(
        starts.len(),
        2,
        "the seed's run and the resumed one: {starts:?}"
    );
    assert!(
        starts[1].1.to_string().contains(act.as_str()),
        "{}",
        starts[1].1
    );

    serving.abort();
    drop(reader);
    let _ = std::fs::remove_dir_all(root);
    let _ = std::fs::remove_file(credential);
}

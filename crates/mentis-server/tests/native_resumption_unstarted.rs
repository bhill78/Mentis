//! A resumed run that cannot be started is recorded under the work (`delivery-failed`, before any
//! start), once, so the work is not left pending with nothing said: a child's real native end
//! resumes a parent whose next run admission refuses.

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
        .join(format!("native-unstarted-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let made = Command::new(python())
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .arg(repo_root().join("crates/mentis-server/tests/support/resumption_side.py"))
        .arg("wiring-unstartable")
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_resumed_run_that_cannot_start_says_so_under_the_work_once() {
    let (root, seeded) = seed_brain();
    let parent = seeded["parent"].as_str().unwrap().to_owned();
    let child = seeded["child"].as_str().unwrap().to_owned();
    let dist = root.join("dist");
    std::fs::create_dir_all(&dist).unwrap();
    std::fs::write(dist.join("index.html"), "<index>").unwrap();
    let credential = root.parent().unwrap().join(format!(
        "{}.owner-auth.json",
        root.file_name().unwrap().to_string_lossy()
    ));
    std::fs::write(&credential, r#"{"format":1,"mode":"trusted-local"}"#).unwrap();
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
    let serving = tokio::spawn(running.serve());

    assert_eq!(ended(reader.as_ref(), &parent), 1, "the seed's first run");
    // The child runs and ends, its parent is resumed, and the resumed run cannot be composed.
    let deadline = Instant::now() + Duration::from_secs(30);
    while caused(reader.as_ref(), "delivery-failed", &parent).is_empty() {
        assert!(
            Instant::now() < deadline,
            "no failure was recorded: child runs ended {}, resumptions {:?}, parent starts {:?}",
            ended(reader.as_ref(), &child),
            caused(reader.as_ref(), "work-resumed", &parent),
            caused(reader.as_ref(), "execution-started", &parent),
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // What the failed run's end asks of the record resumes nothing further.
    tokio::time::sleep(Duration::from_millis(750)).await;
    let resumed = caused(reader.as_ref(), "work-resumed", &parent);
    assert_eq!(resumed.len(), 1, "resumed once: {resumed:?}");
    let failed = caused(reader.as_ref(), "delivery-failed", &parent);
    assert_eq!(failed.len(), 1, "said once: {failed:?}");
    assert_eq!(failed[0].1["stage"], "handoff");
    assert_eq!(failed[0].1["before_execution_started"], true);
    assert_eq!(
        caused(reader.as_ref(), "execution-started", &parent).len(),
        1,
        "only the seed's run"
    );

    serving.abort();
    drop(reader);
    let _ = std::fs::remove_dir_all(root);
    let _ = std::fs::remove_file(credential);
}

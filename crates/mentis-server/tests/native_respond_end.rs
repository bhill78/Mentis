//! A claim made through `respond` by a real native run is handed over to that run's end: the door
//! writes the reply, the claim and `outcome-pending` while the run is going, and the run's native
//! end reconciles it to `expectation-met`, which resumes the work waiting on it.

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

/// The UI build the Turn job's render check reads.
fn dist() -> PathBuf {
    PathBuf::from(std::env::var_os("MENTIS_R1_FIXTURES").expect("MENTIS_R1_FIXTURES"))
        .join("py-b8e324c")
        .join("apps")
        .join("fluid-web")
        .join("dist")
}

fn seed_brain() -> (PathBuf, Value) {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("native-respond-end-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let made = Command::new(python())
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .arg(repo_root().join("crates/mentis-server/tests/support/resumption_side.py"))
        .arg("wiring")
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

/// (act, actor, because, detail) of every act caused by `request`, in write order.
fn story(reader: &dyn RecordReader, request: &str) -> Vec<(String, String, String, Value)> {
    let mut scope = reader.read_scope(ReadClass::Foreground).unwrap();
    let mut out = Vec::new();
    scope
        .query(
            "SELECT act, actor, because, detail FROM operational WHERE caused_by = ?1 ORDER BY seq",
            &[Param::Text(request)],
            &mut |row| {
                out.push((
                    row.value(0)?.text().unwrap_or("").to_owned(),
                    row.value(1)?.text().unwrap_or("").to_owned(),
                    row.value(2)?.text().unwrap_or("").to_owned(),
                    serde_json::from_str(row.value(3)?.text().unwrap_or("null")).unwrap(),
                ));
                Ok(Flow::Continue)
            },
        )
        .unwrap();
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_claim_made_through_respond_is_held_for_the_run_and_met_by_its_native_end() {
    let (root, seeded) = seed_brain();
    let parent = seeded["parent"].as_str().unwrap().to_owned();
    let child = seeded["child"].as_str().unwrap().to_owned();
    let log = root.join("responded.jsonl");
    let credential = root.parent().unwrap().join(format!(
        "{}.owner-auth.json",
        root.file_name().unwrap().to_string_lossy()
    ));
    std::fs::write(&credential, r#"{"format":1,"mode":"trusted-local"}"#).unwrap();
    let reader = front::brain::open::<front::brain::Opener>(&root).unwrap();

    // This integration-test binary contains one test, so its launch settings cannot race another.
    unsafe {
        std::env::set_var("MENTIS_DISPATCH", "rust");
        std::env::set_var("MENTIS_RUST_WRITES", "respond");
        std::env::set_var("MENTIS_RESPOND_LOG", &log);
    }
    let running = front::start_with(
        Config {
            brain: root.clone(),
            workspace: root.clone(),
            host: "127.0.0.1".into(),
            port: 0,
            upstream: "127.0.0.1:9".parse().unwrap(),
            dist: dist(),
            route_table: None,
            secret: SECRET.into(),
            drain_limit: Duration::from_secs(2),
            mars: vec![
                python().to_string_lossy().into_owned(),
                repo_root()
                    .join("tests/fakes/mars_native_respond_stand_in.py")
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

    // Native startup recovery runs the delegated piece; it answers and claims met; its end meets
    // it and resumes the parent, whose run does the same.
    let deadline = Instant::now() + Duration::from_secs(30);
    while caused(reader.as_ref(), "expectation-met", &parent).is_empty() {
        assert!(
            Instant::now() < deadline,
            "the parent was not met: answered {:?}\nchild {:#?}\nparent {:#?}",
            std::fs::read_to_string(&log),
            story(reader.as_ref(), &child),
            story(reader.as_ref(), &parent),
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(Duration::from_millis(750)).await;

    let said: Vec<Value> = std::fs::read_to_string(&log)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(
        said.len(),
        2,
        "the child's respond and the parent's: {said:?}"
    );
    assert!(said.iter().all(|one| one["status"] == 200), "{said:?}");

    for (request, carrier) in [(&child, &seeded["helper"]), (&parent, &seeded["agent"])] {
        let story = story(reader.as_ref(), request);
        let at = |act: &str| -> Vec<usize> {
            story
                .iter()
                .enumerate()
                .filter(|(_, one)| one.0 == act)
                .map(|(at, _)| at)
                .collect()
        };
        let claimed = at("outcome-claimed");
        assert_eq!(claimed.len(), 1, "one claim, respond's: {story:#?}");
        assert_eq!(story[claimed[0]].1, carrier.as_str().unwrap());
        let pending = at("outcome-pending");
        assert!(
            !pending.is_empty(),
            "held while its run was going: {story:#?}"
        );
        assert_eq!(
            story[pending[0]].3["reasons"][0], "its run has not ended yet",
            "{story:#?}"
        );
        let met = at("expectation-met");
        assert_eq!(met.len(), 1, "met once, after its run ended: {story:#?}");
        // The run that claimed ended before the claim was met.
        let (start, _) = caused(reader.as_ref(), "execution-started", request)
            .pop()
            .unwrap();
        assert_eq!(caused(reader.as_ref(), "result-returned", &start).len(), 1);
        assert!(claimed[0] < pending[0] && pending[0] < met[0], "{story:#?}");
    }
    assert_eq!(caused(reader.as_ref(), "work-resumed", &parent).len(), 1);
    assert_eq!(
        caused(reader.as_ref(), "execution-started", &child).len(),
        1
    );
    assert_eq!(
        caused(reader.as_ref(), "execution-started", &parent).len(),
        2
    );
    assert!(caused(reader.as_ref(), "problem-noticed", &parent).is_empty());
    assert!(caused(reader.as_ref(), "problem-noticed", &child).is_empty());

    serving.abort();
    drop(reader);
    let _ = std::fs::remove_dir_all(root);
    let _ = std::fs::remove_file(credential);
}

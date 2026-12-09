//! The end of a native run resumes the work that was waiting on it: a child handed back through a
//! real MARS process (started by native delegation recovery) ends, its parent's `work-resumed` is recorded once, and the parent runs again
//! with that act as its hand-off. The parent's own run ending resumes nothing more.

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
        .join(format!("native-resumption-{}", std::process::id()));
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_child_s_native_run_ending_resumes_its_parent_once() {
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
    // Nothing is handed over here: the delegation recorded with no run is what native startup
    // recovery starts, once, and its run's end is the end this test is about.
    // The child runs and ends; that end resumes the parent, whose second run then ends too.
    let deadline = Instant::now() + Duration::from_secs(30);
    while ended(reader.as_ref(), &parent) < 2 {
        assert!(
            Instant::now() < deadline,
            "the parent did not run again: child runs ended {}, resumptions {:?}, parent starts {:?}",
            ended(reader.as_ref(), &child),
            caused(reader.as_ref(), "work-resumed", &parent),
            caused(reader.as_ref(), "execution-started", &parent),
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(ended(reader.as_ref(), &child), 1);
    let resumed = caused(reader.as_ref(), "work-resumed", &parent);
    assert_eq!(resumed.len(), 1, "resumed once: {resumed:?}");
    let (act, detail) = &resumed[0];
    assert_eq!(detail["event"]["kind"], "child-ended");
    assert_eq!(detail["event"]["expectation"], child);
    assert_eq!(detail["required"][0]["expectation"], child);
    assert_eq!(detail["required"][0]["state"], "returned");
    assert_eq!(detail["carrier"], seeded["agent"]);
    let starts = caused(reader.as_ref(), "execution-started", &parent);
    assert_eq!(starts.len(), 2, "the seed's run and the resumed one: {starts:?}");
    assert!(
        starts[1].1.to_string().contains(act.as_str()),
        "the resumed run's start names its hand-off {act}: {}",
        starts[1].1
    );

    // THE RESUMED RUN WAS HANDED ITS PROMPT, AND SAYS SO (delivery observability, A-1): one
    // `prompt-sent` under its start, whose spans tile the prompt, and whose digest its end keeps.
    let receipts = caused(reader.as_ref(), "prompt-sent", &starts[1].0);
    assert_eq!(receipts.len(), 1, "{receipts:?}");
    assert_eq!(receipts[0].1["manifest_ok"], true, "{:?}", receipts[0].1);
    assert_eq!(receipts[0].1["run"], starts[1].0.as_str());
    // The child's fresh run, likewise.
    let child_start = &caused(reader.as_ref(), "execution-started", &child)[0].0;
    let child_receipts = caused(reader.as_ref(), "prompt-sent", child_start);
    assert_eq!(child_receipts.len(), 1, "{child_receipts:?}");
    assert_eq!(child_receipts[0].1["manifest_ok"], true);
    let child_end = caused(reader.as_ref(), "result-returned", child_start);
    assert_eq!(
        child_end[0].1["sent_digest"]["sha256"],
        child_receipts[0].1["sha256"]
    );

    // The parent's own run ending asks again and finds nothing new.
    tokio::time::sleep(Duration::from_millis(750)).await;
    assert_eq!(caused(reader.as_ref(), "work-resumed", &parent).len(), 1);
    assert_eq!(caused(reader.as_ref(), "execution-started", &parent).len(), 2);
    assert!(caused(reader.as_ref(), "problem-noticed", &parent).is_empty());

    serving.abort();
    drop(reader);
    let _ = std::fs::remove_dir_all(root);
    let _ = std::fs::remove_file(credential);
}

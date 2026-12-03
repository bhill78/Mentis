//! `GET /fluid/api/result-ref?ref=<id>`: Python's answer, byte for byte, or forwarded. One seeded
//! Brain (`compose_side.py seed`: posts, requests, a finding, Participants, a Conversation, a Brain
//! record, held and purged files, acquired material), each reference asked of Python's own
//! `fluid.route` and of the front's handler; and the refusals of a reference list that isn't one.
//! The Python-free flow is in `tests/artifact_serve.rs` (the fresh Brain's posted picture).

#[path = "../../mentis-rules/tests/support/mod.rs"]
mod support;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use mentis_ops::window::Window;
use mentis_record::{Brain, BrainOpener, RecordReader};
use mentis_server::front::snapshot::Snapshots;
use mentis_server::handlers::{self, Ask, Context, Reply};
use mentis_server::mars::runs::Runs;
use serde_json::{Value, json};

fn side() -> PathBuf {
    support::repo_root().join("crates/mentis-server/tests/support/compose_side.py")
}

fn python(args: &[&str]) -> Vec<u8> {
    let done = support::python().args(args).output().expect("Python starts");
    assert!(
        done.status.success(),
        "Python: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    done.stdout
}

fn context(brain: &Path) -> Context {
    let record: Arc<dyn RecordReader> = Arc::new(Brain::open(brain).unwrap());
    Context {
        dist: brain.with_file_name("no-dist"),
        brain: brain.to_path_buf(),
        record,
        snapshots: Arc::new(Snapshots::held_without_record_for_server_test(Arc::new(
            Runs::new(),
        ))),
        window: Arc::new(Window::new(brain, &brain.with_file_name("no-dist"))),
        runs: Arc::new(mentis_ops::working_views::Registry::new(1)),
        needs_you: Arc::new(mentis_ops::working_views::Registry::new(1)),
        current_work: mentis_ops::current_work::CurrentWork::new(),
    }
}

fn rust_says(context: &Context, query: &str) -> Reply {
    let route = handlers::find("result-ref").expect("this build has the route");
    (route.answer)(
        context,
        &Ask {
            gone: Arc::new(AtomicBool::new(false)),
            method: "GET".to_owned(),
            path: "/fluid/api/result-ref".to_owned(),
            query: query.to_owned(),
            headers: Vec::new(),
        },
    )
}

#[test]
fn a_launch_reference_reads_as_python_reads_it() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("result-ref-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let root = dir.join("brain");
    python(&[
        "-c",
        "import sys\nfrom mentis.api import create_corpus\ncreate_corpus(sys.argv[1]).close()",
        root.to_str().unwrap(),
    ]);
    let side = side();
    let ids: Value = serde_json::from_slice(&python(&[
        side.to_str().unwrap(),
        "seed",
        root.to_str().unwrap(),
    ]))
    .unwrap();
    let mut queries: Vec<String> = ids
        .as_object()
        .unwrap()
        .values()
        .filter_map(Value::as_str)
        .map(|id| format!("ref={id}"))
        .collect();
    let named = ids["named"].as_str().unwrap();
    queries.extend([
        "ref=ent-000000000000".to_owned(),
        "ref=opr-000000000000".to_owned(),
        "ref=adm-000000000000".to_owned(),
        "ref=nothing".to_owned(),
        format!("ref=%20{named}%20,{named}"),
        format!("ref={named}&ref=other"),
        // refusals
        String::new(),
        "ref=".to_owned(),
        "ref=a,b".to_owned(),
        "other=1".to_owned(),
    ]);
    let cases: Vec<Value> = queries.iter().map(|q| json!(["result-ref", q])).collect();
    let cases_file = dir.join("cases.json");
    std::fs::write(&cases_file, serde_json::to_vec(&cases).unwrap()).unwrap();
    let theirs: Vec<Value> = serde_json::from_slice(&python(&[
        side.to_str().unwrap(),
        "fluid",
        root.to_str().unwrap(),
        cases_file.to_str().unwrap(),
    ]))
    .unwrap();

    let context = context(&root);
    let mut answered = 0;
    for (query, theirs) in queries.iter().zip(&theirs) {
        match rust_says(&context, query) {
            Reply::Answer { status, body, .. } => {
                assert_eq!(
                    (
                        Some(u64::from(status)),
                        String::from_utf8(body).unwrap().as_str()
                    ),
                    (theirs["status"].as_u64(), theirs["body"].as_str().unwrap()),
                    "{query}"
                );
                answered += 1;
            }
            Reply::NotOwned | Reply::Unavailable | Reply::Busy => {
                panic!("{query}: not answered; Python says {theirs}")
            }
        }
    }
    assert_eq!(answered, queries.len());
    // `a/b` is refused by Python in words holding its repr: Python's to say.
    assert_eq!(rust_says(&context, "ref=a/b"), Reply::NotOwned);
}

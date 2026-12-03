//! `GET /fluid/api/needs-you/brain`: the binding Quiet puts on every write, byte for byte with
//! Python's Fluid handler. Rust serves the key computed once when it opens the Brain; the test
//! asks Python and Rust on the same seeded Brain at the same canonical path.

#[path = "../../mentis-rules/tests/support/mod.rs"]
mod support;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use mentis_ops::window::Window;
use mentis_record::{Brain, BrainOpener, RecordReader};
use mentis_server::front::{brain, snapshot::Snapshots};
use mentis_server::handlers::{self, Ask, Context, Reply};
use mentis_server::mars::runs::Runs;

const ORACLE: &str = r#"
import json, sys, types, urllib.parse
from mentis import api, fluid
root, raw = sys.argv[1], sys.argv[2]
corpus = api.open_corpus(root, access="read")
st = types.SimpleNamespace(corpus=corpus, cv=None)
query = urllib.parse.parse_qs(raw)
sys.stdout.write(json.dumps(fluid.route(st, "/fluid/api/needs-you/brain", query)))
"#;

fn python_says(root: &Path, query: &str) -> String {
    let done = support::python()
        .args(["-c", ORACLE])
        .arg(root)
        .arg(query)
        .output()
        .expect("Python starts");
    assert!(
        done.status.success(),
        "Python failed: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    String::from_utf8(done.stdout).expect("Python's output is UTF-8")
}

fn context(brain_path: &Path) -> Context {
    let record: Arc<dyn RecordReader> = Arc::new(Brain::open(brain_path).unwrap());
    let brain_key = brain::key(brain_path, record.as_ref());
    Context {
        dist: brain_path.with_file_name("no-dist"),
        brain: brain_path.to_path_buf(),
        record,
        brain_key,
        snapshots: Arc::new(Snapshots::held_without_record_for_server_test(Arc::new(
            Runs::new(),
        ))),
        window: Arc::new(Window::new(
            brain_path,
            &brain_path.with_file_name("no-dist"),
        )),
        runs: Arc::new(mentis_ops::working_views::Registry::new(1)),
        needs_you: Arc::new(mentis_ops::working_views::Registry::new(1)),
        current_work: mentis_ops::current_work::CurrentWork::new(),
    }
}

fn rust_says(context: &Context, path: &str, query: &str) -> Reply {
    let route = handlers::find("needs-you-brain").expect("this build has the route");
    (route.answer)(
        context,
        &Ask {
            gone: Arc::new(AtomicBool::new(false)),
            method: "GET".to_owned(),
            path: path.to_owned(),
            query: query.to_owned(),
            headers: Vec::new(),
        },
    )
}

#[test]
fn the_page_binding_is_python_s_exact_answer_from_the_native_write_key() {
    let brain_path: PathBuf = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("brain-binding-{}", std::process::id()))
        .join("brain");
    support::seed(&brain_path);
    let context = context(&brain_path);

    for query in ["", "ignored=yes&ids=also-ignored"] {
        match rust_says(&context, "/fluid/api/needs-you/brain", query) {
            Reply::Answer {
                status: 200,
                content_type: "application/json",
                body,
            } => assert_eq!(
                String::from_utf8(body).unwrap(),
                python_says(&brain_path, query),
                "query {query:?}"
            ),
            other => panic!("the binding was not answered: {other:?}"),
        }
    }

    assert_eq!(
        rust_says(&context, "/fluid/api/needs-you/about", ""),
        Reply::NotOwned
    );
}

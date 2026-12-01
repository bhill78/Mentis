//! **`GET /api/brain?identity=1`: Python's bytes, or forwarded.** One BRAIN-SEED, its manifest
//! (`mentis-corpus.json`) rewritten case by case; each case asked of the front's handler and of
//! Python's own `_routes` on the same directory. Every case that must be answered is asserted to
//! have been, and every case that must forward, to have forwarded.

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

const ORACLE: &str = r#"
import json, sys, types
from mentis import api, web
root, raw = sys.argv[1], sys.argv[2]
import urllib.parse
corpus = api.open_corpus(root, access="read")
st = types.SimpleNamespace(cv=None, corpus=corpus, brain=None)
query = urllib.parse.parse_qs(raw)
sys.stdout.write(json.dumps(web._routes(st, "/api/brain", query, None, "GET"), default=str))
"#;

fn python_says(root: &str, query: &str) -> String {
    let done = support::python()
        .args(["-c", ORACLE, root, query])
        .output()
        .expect("Python starts");
    assert!(
        done.status.success(),
        "Python failed: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    String::from_utf8(done.stdout).expect("Python's output is UTF-8")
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
        conversation_work: Arc::new(mentis_ops::working_views::Registry::new(1)),
    current_work: mentis_ops::current_work::CurrentWork::new(),
    }
}

fn rust_says(context: &Context, path: &str, query: &str) -> Reply {
    let route = handlers::find("brain-identity").expect("this build has the route");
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

enum Manifest {
    Text(&'static [u8]),
    Missing,
}

#[test]
fn which_brain_this_is_is_python_s_answer_or_forwarded() {
    let brain: PathBuf = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("brain-identity-{}", std::process::id()))
        .join("brain");
    support::seed(&brain);
    let marker = brain.join("mentis-corpus.json");
    let seeded = std::fs::read(&marker).ok();
    let context = context(&brain);
    let root = brain.to_str().unwrap().to_owned();

    use Manifest::*;
    // (what, manifest, query, answered)
    let cases: Vec<(&str, Manifest, &str, bool)> = vec![
        ("named", Text(br#"{"corpus_version": 1, "corpus_id": "x", "name": "Day to day", "created_at": 1.5, "role": "day-to-day"}"#), "identity=1", true),
        ("any identity value", Text(br#"{"name": "n", "role": "development"}"#), "identity=0", true),
        ("other fields too", Text(br#"{"name": "n"}"#), "participant=%40P&identity=yes", true),
        ("unicode", Text("{\"name\": \"Caf\u{e9} \u{2615} \u{1F9E0}\", \"role\": \"dev\\u00e9\"}".as_bytes()), "identity=1", true),
        ("falsy", Text(br#"{"name": "", "role": 0}"#), "identity=1", true),
        ("not strings", Text(br#"{"name": ["a", 2], "role": {"x": 1.0, "y": 1e400, "z": 12345678901234567890123}}"#), "identity=1", true),
        ("neither", Text(br#"{}"#), "identity=1", true),
        ("duplicate key", Text(br#"{"name": "first", "role": "r", "name": "last"}"#), "identity=1", true),
        ("this version", Text(br#"{"corpus_version": 1, "name": "n"}"#), "identity=1", true),
        ("version true", Text(br#"{"corpus_version": true, "name": "n"}"#), "identity=1", true),
        ("version text", Text(br#"{"corpus_version": "9", "name": "n"}"#), "identity=1", true),
        ("version float", Text(br#"{"corpus_version": 9.0, "name": "n"}"#), "identity=1", true),
        ("version negative", Text(br#"{"corpus_version": -4, "name": "n"}"#), "identity=1", true),
        ("newer", Text(br#"{"corpus_version": 2, "name": "n"}"#), "identity=1", true),
        ("much newer", Text(br#"{"corpus_version": 100000000000000000000000, "name": "n"}"#), "identity=1", true),
        ("no manifest", Missing, "identity=1", true),
        ("not JSON", Text(b"{name"), "identity=1", false),
        ("a list", Text(b"[1, 2]"), "identity=1", false),
        ("BOM", Text(b"\xef\xbb\xbf{\"name\": \"n\"}"), "identity=1", false),
        ("not UTF-8", Text(b"{\"name\": \"\xff\"}"), "identity=1", false),
        ("orientation", Text(br#"{"name": "n"}"#), "", false),
        ("blank identity", Text(br#"{"name": "n"}"#), "identity=", false),
    ];
    for (what, manifest, query, must_answer) in cases {
        match manifest {
            Text(bytes) => std::fs::write(&marker, bytes).unwrap(),
            Missing => {
                let _ = std::fs::remove_file(&marker);
            }
        }
        match rust_says(&context, "/api/brain", query) {
            Reply::Answer {
                status: 200,
                content_type: "application/json",
                body,
            } => {
                assert!(must_answer, "{what}: answered where it must forward");
                let want = python_says(&root, query);
                assert_eq!(String::from_utf8(body).unwrap(), want, "{what}");
            }
            Reply::NotOwned => assert!(!must_answer, "{what}: forwarded"),
            other => panic!("{what}: {other:?}"),
        }
    }
    assert_eq!(
        rust_says(&context, "/api/brain/overview", "identity=1"),
        Reply::NotOwned
    );

    // A Brain path `abspath` would rewrite forwards: Python's `corpus_path` (and its words) carry
    // the rewritten one. Python is asked too, to show that it does rewrite it.
    let trailing = format!("{root}{}", std::path::MAIN_SEPARATOR);
    let mut odd = context;
    odd.brain = PathBuf::from(&trailing);
    std::fs::write(&marker, br#"{"name": "n"}"#).unwrap();
    assert_eq!(rust_says(&odd, "/api/brain", "identity=1"), Reply::NotOwned);
    assert!(python_says(&trailing, "identity=1").contains(&support_json(&root)));
    std::fs::remove_file(&marker).unwrap();
    assert_eq!(rust_says(&odd, "/api/brain", "identity=1"), Reply::NotOwned);

    if let Some(seeded) = seeded {
        std::fs::write(&marker, seeded).unwrap();
    }
}

/// `"corpus_path": "<root>"` as `json.dumps` writes it.
fn support_json(root: &str) -> String {
    format!(
        "\"corpus_path\": {},",
        mentis_record::pyjson::Py::str(root).dumps()
    )
}

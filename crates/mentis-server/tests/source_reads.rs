//! **Byte equality on the wire.** `sources` across its arguments answers the exact bytes of
//! Python's `json.dumps(_result(...), default=str)` on the same Brain, or is forwarded.
//! `support/source_reads_side.py` says what Python says, on a changed BRAIN-SEED holding declared
//! collections, sweeps and a scope revision.
//!
//! A read that always forwarded would pass silently, so each op is counted, the counts are printed
//! (`-- --nocapture`), and what must be answered is asserted to have been.

#[path = "../../mentis-rules/tests/support/mod.rs"]
mod support;

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use mentis_ops::window::Window;
use mentis_record::{Brain, BrainOpener, RecordReader};
use mentis_server::source_reads::{MOVED, read};
use mentis_server::worker_reads::Read;
use serde_json::Value;

fn side(arg: &str, brain: &Path) -> String {
    let script = support::repo_root()
        .join("crates")
        .join("mentis-server")
        .join("tests")
        .join("support")
        .join("source_reads_side.py");
    let done = support::python()
        .arg(script)
        .arg(arg)
        .arg(brain)
        .output()
        .expect("Python starts");
    assert!(
        done.status.success(),
        "Python failed: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    String::from_utf8(done.stdout).expect("Python's output is UTF-8")
}

struct World {
    brain: PathBuf,
    window: Window,
    cases: Vec<Value>,
}

fn world(bad: bool) -> &'static World {
    static GOOD: OnceLock<World> = OnceLock::new();
    static BAD: OnceLock<World> = OnceLock::new();
    let cell = if bad { &BAD } else { &GOOD };
    cell.get_or_init(|| {
        let name = if bad {
            "source-reads-bad"
        } else {
            "source-reads"
        };
        let brain = support::changed_seed(env!("CARGO_TARGET_TMPDIR").as_ref(), name);
        side(if bad { "change-bad" } else { "change" }, &brain);
        let answers = side(if bad { "wire-bad" } else { "wire" }, &brain);
        let dist = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-dist"));
        std::fs::create_dir_all(&dist).unwrap();
        let window = Window::new(&brain, &dist);
        let cases = serde_json::from_str::<Value>(&answers).unwrap()["cases"]
            .as_array()
            .unwrap()
            .clone();
        World {
            brain,
            window,
            cases,
        }
    })
}

/// What the compared answers have to have held between them: each a behaviour.
const NEEDLES: &[&str] = &[
    "\"scope_revised\": true",
    "\"label\": \"An Entry Title\"",
    "\"objects_present\": ",
    "\"next_offset\": 2",
    "\"matched\": ",
    "caf\\u00e9",
    "names 2 collections; give its id (col-...)",
    "names 0 collections; give its id (col-...)",
    "is one of ['absent', 'present']",
    "acquired material as recorded",
    "not acquired \\u00b7 outside scope",
    "\"reason\": \"over the size bound\"",
    "\"reason\": \"unreadable\"",
    "not acquired \\u00b7 not observed",
    "\"target\": \"recorded absent\"",
    "outside collection",
    "same document",
    "\"projection\": \"capture-time\"",
    "capture-time reference must name this collection and key",
    "\"holds_now\": true",
    "derived when read",
    "\"same_content\": [{",
    "\"payload_type_note\": ",
    "a fixed Git-blob type",
    "the filename that selected this blob",
    "without reading their signature",
    "change evidence",
    "author's claim",
    "utf-8 (with BOM)",
    "\"bytes_b64\": ",
    "was purged; its bytes are no longer held",
    " are missing; nothing is served",
    " are corrupt; nothing is served",
    "there are no bytes for it",
    "is not a Bulk Source acquisition",
    "is not an Admission in this corpus",
    "has never been acquired in",
    "is past the end",
    "\"display\": \"pages 1",
    "pdf-page/1:p1:0-",
    "there is no text to read",
    "`extraction` is an extractor id",
    "is not registered here",
];

/// Every case of one world: Python's bytes, or a forward. Returns (answered, by_the_door, raised).
fn compare(world: &World, reader: &dyn RecordReader, label: &str) -> (u32, u32, u32) {
    let mut answered = 0;
    let mut forwarded = 0;
    let mut raised = 0;
    let mut failures: Vec<String> = Vec::new();
    let mut compared: Vec<String> = Vec::new();
    for case in &world.cases {
        let op = case["op"].as_str().unwrap();
        let args = case["args"].as_object().unwrap();
        let must_forward = case["forward"].as_bool().unwrap();
        let body = case.get("body").and_then(Value::as_str);
        match read(op, args, reader, &world.window) {
            Read::Body(got) => {
                let got = String::from_utf8(got).expect("an answer is UTF-8");
                if must_forward {
                    failures.push(format!("{op} {args:?}: must forward, answered {got}"));
                } else if case.get("raises").is_some() {
                    failures.push(format!(
                        "{op} {args:?}: Python raised {}, this answered {got}",
                        case["raises"]
                    ));
                } else if body == Some(got.as_str()) {
                    answered += 1;
                    compared.push(got);
                } else {
                    failures.push(format!(
                        "{op} {args:?}:\n  python {}\n  rust   {got}",
                        body.unwrap_or("?")
                    ));
                }
            }
            Read::NotOwned | Read::Unavailable => {
                if case.get("raises").is_some() {
                    raised += 1;
                } else {
                    forwarded += 1;
                }
            }
            other => failures.push(format!("{op} {args:?}: {other:?}")),
        }
    }
    println!(
        "{label}: {} cases, {answered} answered, {forwarded} forwarded, {raised} raised in Python and forwarded",
        world.cases.len()
    );
    let shown = failures.len().min(12);
    assert!(
        failures.is_empty(),
        "{} differ, first {shown}:\n{}",
        failures.len(),
        failures[..shown].join("\n")
    );
    let needles: &[&str] = if label == "clean seed" { NEEDLES } else { &[] };
    for needle in needles {
        assert!(
            compared.iter().any(|body| body.contains(needle)),
            "no answer compared held {needle}"
        );
    }
    (answered, forwarded, raised)
}

#[test]
fn sources_is_python_s_bytes_or_forwarded() {
    let good = world(false);
    let reader = Brain::open(&good.brain).unwrap();
    let (answered, _, _) = compare(good, &reader, "clean seed");
    assert!(answered > 20, "too little answered: {answered}");

    // A record Python's own reads raise on: the door forwards every one, and answers nothing
    // Python raised.
    let bad = world(true);
    let bad_reader = Brain::open(&bad.brain).unwrap();
    let (bad_answered, _, bad_raised) = compare(bad, &bad_reader, "bad seed");
    assert_eq!(
        bad_answered, 1,
        "one collection of the bad seed reads cleanly"
    );
    assert!(
        bad_raised > 0,
        "the bad seed must hold cases Python raises on"
    );
}

/// What one collection's reads cost does not follow the record: Turns and another collection's
/// history leave the answers as they were and the time within bounds.
#[test]
fn a_collection_s_reads_are_independent_of_tenfold_unrelated_history() {
    let brain = support::changed_seed(env!("CARGO_TARGET_TMPDIR").as_ref(), "source-tenfold");
    side("change", &brain);
    let dist = Path::new(env!("CARGO_TARGET_TMPDIR")).join("source-tenfold-dist");
    std::fs::create_dir_all(&dist).unwrap();
    let window = Window::new(&brain, &dist);
    let asks = [
        ("sources", serde_json::json!({"collection": "col-docs"})),
        (
            "source_history",
            serde_json::json!({"collection": "col-docs", "path": "notes/a.md"}),
        ),
        (
            "source_links",
            serde_json::json!({"collection": "col-links", "path": "notes/index.md"}),
        ),
        (
            "read_source",
            serde_json::json!({"collection": "col-docs", "path": "notes/a.md"}),
        ),
    ];
    let run = || {
        let record = Brain::open(&brain).unwrap();
        asks.iter()
            .map(|(op, args)| {
                let mut best = Duration::MAX;
                let mut answer = None;
                for _ in 0..5 {
                    let started = Instant::now();
                    let got = read(op, args.as_object().unwrap(), &record, &window);
                    best = best.min(started.elapsed());
                    let Read::Body(body) = got else {
                        panic!("{op} {args}: {got:?}");
                    };
                    answer = Some(body);
                }
                (answer.unwrap(), best)
            })
            .collect::<Vec<_>>()
    };
    let before = run();
    let grown: Value = serde_json::from_str(&side("grow", &brain)).unwrap();
    assert_eq!(grown["turns"], 2000);
    let after = run();
    for (((op, _), (first, small)), (again, large)) in asks.iter().zip(&before).zip(&after) {
        assert_eq!(again, first, "unrelated history cannot change {op}");
        eprintln!("{op} over unrelated history: {small:?} -> {large:?}");
        assert!(
            *large <= small.saturating_mul(10).max(Duration::from_millis(50)),
            "tenfold unrelated-history guard, {op}: {small:?} -> {large:?}"
        );
    }
}

/// The door claims only what it answers.
#[test]
fn moved_is_what_this_door_answers() {
    assert_eq!(
        MOVED,
        ["sources", "source_history", "source_links", "read_source"]
    );
}

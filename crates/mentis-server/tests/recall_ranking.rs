//! **Worker `recall` against Python, byte for byte**, on a Brain that reaches both knowledge
//! bounds, the length floor, ties of rank, every trailer shape and the persona and whole-Brain
//! forms (`support/recall_side.py`). No case may forward. And its cost must not follow history the
//! question's statements are no part of.

#[path = "../../mentis-rules/tests/support/mod.rs"]
mod support;

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use mentis_ops::ReadClass;
use mentis_ops::window::Window;
use mentis_record::{Brain, BrainOpener, RecordReader};
use mentis_server::object_worker_reads;
use mentis_server::worker_reads::Read;
use serde_json::{Map, Value};

const NO_IDENTITY: object_worker_reads::ReadIdentity = object_worker_reads::ReadIdentity {
    participant: None,
    execution: None,
};

fn side(args: &[&str]) -> Value {
    let script = support::repo_root().join("crates/mentis-server/tests/support/recall_side.py");
    let done = support::python()
        .arg(script)
        .args(args)
        .output()
        .expect("Python starts");
    assert!(
        done.status.success(),
        "Python failed: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    let out = String::from_utf8(done.stdout).expect("Python's output is UTF-8");
    let last = out
        .lines()
        .rev()
        .find(|line| line.starts_with('{'))
        .expect("Python printed its answer");
    serde_json::from_str(last).unwrap()
}

fn world() -> &'static (PathBuf, Value) {
    static WORLD: OnceLock<(PathBuf, Value)> = OnceLock::new();
    WORLD.get_or_init(|| {
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("recall-ranking-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let seeded = side(&["seed", root.to_str().unwrap()]);
        (root, seeded)
    })
}

fn asked(root: &Path, args: &Map<String, Value>) -> Read {
    let record = Brain::open(root).unwrap();
    let window = Window::new(root, &root.join("no-dist"));
    object_worker_reads::read("recall", args, &record, &window, &NO_IDENTITY)
}

/// Where two answers first differ, with what surrounds it.
fn first_difference(python: &str, rust: &str) -> String {
    let at = python
        .bytes()
        .zip(rust.bytes())
        .position(|(left, right)| left != right)
        .unwrap_or_else(|| python.len().min(rust.len()));
    let around = |text: &str| {
        let from = (at.saturating_sub(200)..=at.min(text.len()))
            .rev()
            .find(|i| text.is_char_boundary(*i))
            .unwrap_or(0);
        text[from..].chars().take(420).collect::<String>()
    };
    format!("python: {}\n  rust:   {}", around(python), around(rust))
}

#[test]
fn every_recall_answers_as_python_does() {
    let (root, seeded) = world();
    let cases = seeded["cases"].as_array().unwrap();
    assert!(cases.len() >= 200, "the oracle lost cases: {}", cases.len());
    let mut failures = Vec::new();
    let mut compared = String::new();
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let python = case["body"].as_str().unwrap();
        match asked(root, case["args"].as_object().unwrap()) {
            Read::Body(body) => {
                let rust = String::from_utf8(body).unwrap();
                if rust != python {
                    failures.push(format!(
                        "{name} {}:\n  {}",
                        case["args"],
                        first_difference(python, &rust)
                    ));
                }
                compared.push_str(&rust);
            }
            other => failures.push(format!("{name} {}: {other:?}", case["args"])),
        }
    }
    let shown = failures.len().min(6);
    assert!(
        failures.is_empty(),
        "{} of {} differ, first {shown}:\n{}",
        failures.len(),
        cases.len(),
        failures[..shown].join("\n")
    );
    // What is hardest to get right was among what compared equal.
    for needle in [
        "adopted knowledge carries the 5 most relevant",
        "relevant experience carries the 5 most relevant",
        "and not delivered as experience: the words of an act",
        "and not delivered as experience: superseded",
        "and not delivered as experience: deleted",
        "concluded from ent-",
        "an outcome of ent-",
        "\"status\": \"adoption_requested\"",
        "\"status\": \"declined\"",
        "\"outcomes_total\": 6",
        "\"resolution\": \"open\"",
        "Gharial notes",
        "\"artifact\": {\"name\": \"gharial.md\"",
        "\"artifact\": null",
        "why this holds: ",
        "persona_note",
        "was superseded; its standing successor",
        "standing personas are named 'Twin'",
        "conversations are named but their contents are not included",
        "earlier contributions not included in compact orientation",
        "is not a Conversation in this record",
        "`limit` is a whole number, not 'none'",
        "Zebrafish flow",
        "The dugong meadow thins in warm water.",
    ] {
        assert!(compared.contains(needle), "no answer compared held {needle}");
    }
}

/// The same on a COPY of a real Brain, migrated through 0007 first (`MENTIS_RECALL_BRAIN`). Both
/// sides' times are printed; every question must be answered, and equally.
#[test]
#[ignore = "needs MENTIS_RECALL_BRAIN, a migrated Brain copy made with the backup API"]
fn a_real_brain_copy_recalls_as_python_does() {
    let root = PathBuf::from(std::env::var("MENTIS_RECALL_BRAIN").expect("a Brain copy"));
    let sampled = side(&["sample", root.to_str().unwrap()]);
    let record = Brain::open(&root).unwrap();
    let window = Window::new(&root, &root.join("no-dist"));
    let (mut python_ms, mut rust_ms) = (Vec::new(), Vec::new());
    let mut failures = Vec::new();
    for case in sampled["cases"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let Some(python) = case["body"].as_str() else {
            println!("{name}: Python raises {}", case["raises"]);
            continue;
        };
        let args = case["args"].as_object().unwrap();
        let started = Instant::now();
        let got = object_worker_reads::read("recall", args, &record, &window, &NO_IDENTITY);
        rust_ms.push(started.elapsed().as_secs_f64() * 1e3);
        python_ms.push(case["py_ms"].as_f64().unwrap());
        match got {
            Read::Body(body) => {
                let rust = String::from_utf8(body).unwrap();
                if rust != python {
                    failures.push(format!("{name}:\n  {}", first_difference(python, &rust)));
                }
            }
            other => failures.push(format!("{name} {}: {other:?}", case["args"])),
        }
    }
    for (who, times) in [("python", &mut python_ms), ("rust", &mut rust_ms)] {
        times.sort_by(f64::total_cmp);
        let at = |share: f64| times[((times.len() - 1) as f64 * share) as usize];
        println!(
            "{who}: {} asked, p50 {:.1} ms, p95 {:.1} ms, most {:.1} ms",
            times.len(),
            at(0.5),
            at(0.95),
            at(1.0)
        );
    }
    let shown = failures.len().min(6);
    assert!(
        failures.is_empty(),
        "{} differ, first {shown}:\n{}",
        failures.len(),
        failures[..shown].join("\n")
    );
}

#[test]
fn considered_material_is_python_s_in_python_s_order() {
    let (root, seeded) = world();
    let record = Brain::open(root).unwrap();
    let asked = seeded["considered"].as_object().unwrap();
    assert!(asked.len() >= 50, "the oracle lost questions: {}", asked.len());
    let mut longest = 0;
    for (question, python) in asked {
        let mut scope = record.read_scope(ReadClass::Agent).unwrap();
        let rust = mentis_ops::recall::considered(&mut *scope, question).unwrap();
        longest = longest.max(rust.len());
        assert_eq!(serde_json::json!(rust), *python, "{question:?}");
    }
    // Past any delivery bound: nothing is cut here.
    assert!(longest > 12, "no question reached much: {longest}");
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

#[test]
fn recall_cost_does_not_follow_unrelated_history() {
    let (root, seeded) = world();
    let home = seeded["home"].as_str().unwrap();
    let small = root.with_file_name(format!("recall-small-{}", std::process::id()));
    let large = root.with_file_name(format!("recall-large-{}", std::process::id()));
    for copy in [&small, &large] {
        let _ = std::fs::remove_dir_all(copy);
        copy_dir(root, copy);
    }
    let questions = [
        "zebrafish pipeline",
        "quokka census",
        "okapi gate",
        "checkpoint wal logger release lease",
        "narwhal tusk",
    ];
    // Each at the home Conversation and at the whole Brain.
    let questions: Vec<(&str, Option<&str>)> = questions
        .iter()
        .flat_map(|question| [(*question, Some(home)), (*question, None)])
        .collect();
    let best = |brain: &Path, (question, at): (&str, Option<&str>)| {
        let mut args = Map::from_iter([("work".to_owned(), Value::from(question))]);
        if let Some(at) = at {
            args.insert("conversation".to_owned(), Value::from(at));
        }
        let mut fastest = Duration::MAX;
        let mut answer = Vec::new();
        for _ in 0..5 {
            let started = Instant::now();
            let got = asked(brain, &args);
            fastest = fastest.min(started.elapsed());
            answer = match got {
                Read::Body(body) => body,
                other => panic!("recall not answered: {other:?}"),
            };
        }
        (answer, fastest)
    };
    let before: Vec<_> = questions.iter().map(|q| best(&small, *q)).collect();
    assert_eq!(side(&["grow", large.to_str().unwrap(), "2000"])["grown"], 2000);
    for (question, (answer, fast)) in questions.into_iter().zip(before) {
        let (after, slow) = best(&large, question);
        assert_eq!(after, answer, "unrelated history cannot change recall");
        let (question, at) = question;
        let question = format!("{question}, {}", at.map_or("whole Brain", |_| "home"));
        eprintln!("recall ({question}) over +2000 unrelated Conversations: {fast:?} -> {slow:?}");
        assert!(
            slow <= fast.saturating_mul(3).max(Duration::from_millis(60)),
            "unrelated-history guard ({question}): {fast:?} -> {slow:?}"
        );
    }
}

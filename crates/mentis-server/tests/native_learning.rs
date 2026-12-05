//! The learning reading a native run's end makes (`operational.learning.after_run`): what each of
//! the five questions fires or rules out, and the one evaluation it opens -- its brief, request,
//! opening act and keys -- written natively and by Python (`learning.consider`) over copies of one
//! record, compared answer by answer and record by record.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use mentis_record::write::{Writer, WriterConfig};
use mentis_server::learning::after_run;
use serde_json::{Value, json};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn side(args: &[&str]) -> Value {
    let python =
        std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON names the oracle");
    let made = Command::new(python)
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .arg(repo_root().join("crates/mentis-server/tests/support/native_learning_side.py"))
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

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn new_id(prefix: &str) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    format!("{prefix}-{:012x}", NEXT.fetch_add(1, Ordering::Relaxed))
}

#[test]
fn a_run_end_reads_and_opens_as_python_does() {
    let tmp = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let seed = tmp.join(format!("native-learning-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&seed);
    let seeded = side(&["seed", seed.to_str().unwrap()]);
    let requests: Vec<&str> = seeded["requests"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| id.as_str().unwrap())
        .collect();
    let execution = seeded["execution"].as_str().unwrap();
    let conversation = seeded["conversation"].as_str().unwrap();
    let seq = seeded["seq"].to_string();
    let native = seed.with_extension("native");
    let python = seed.with_extension("python");
    for copy in [&native, &python] {
        let _ = std::fs::remove_dir_all(copy);
        copy_tree(&seed, copy);
    }

    let mut args = vec!["consider", python.to_str().unwrap()];
    args.extend(&requests);
    let expected = side(&args);

    let (writer, task) = Writer::open(&native, WriterConfig::default()).unwrap();
    let mut answers = Vec::new();
    for request in &requests {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs_f64();
        let considered =
            after_run(&writer, &native, request, Some(execution), now, new_id).unwrap();
        // The question's name: why it couldn't be read is worded by each side.
        let unread: Vec<&str> = considered
            .unread
            .iter()
            .map(|said| said.split(':').next().unwrap())
            .collect();
        answers.push(json!({
            "why": considered.why,
            "fired": considered.fired,
            "ruled_out": considered.ruled_out,
            "deduped": considered.deduped,
            "unread": unread,
            "opened": considered.opened.is_some(),
            "work": considered.opened.map(|opened| opened.words),
        }));
    }
    drop(writer);
    task.join();
    let expected = expected.as_array().unwrap();
    assert_eq!(answers.len(), expected.len());
    for (at, (native, python)) in answers.iter().zip(expected).enumerate() {
        assert_eq!(
            native, python,
            "the answer for request {at} ({})",
            requests[at]
        );
    }
    assert!(answers.iter().all(|answer| answer["fired"]
        .as_array().unwrap().iter().all(|signal|
            signal["facts"]["lesson"].as_str() != Some(conversation))),
        "a Conversation is context, not adopted material");
    let wrote = side(&["rows", native.to_str().unwrap(), &seq]);
    let written = side(&["rows", python.to_str().unwrap(), &seq]);
    let (wrote, written) = (wrote.as_array().unwrap(), written.as_array().unwrap());
    for (at, (native, python)) in wrote.iter().zip(written).enumerate() {
        assert_eq!(native, python, "record {at}");
    }
    assert_eq!(wrote.len(), written.len());
    // Which ends opened an evaluation: the second ask of the same corrections is deduped, an
    // ordinary end, a single correction or failure, and an evaluation itself open nothing.
    let opened: Vec<bool> = answers.iter().map(|a| a["opened"] == true).collect();
    assert_eq!(
        opened,
        [
            false, true, false, true, false, true, false, false, true, true, true, true, false,
            true, true, true, true, true, true
        ],
        "which ends opened an evaluation"
    );
    // The adopted material read against a short ending: the one lesson, then the items that
    // speak to it and stood before it, the delivered and named one among them.
    let adopted = |at: usize| -> Vec<&Value> {
        answers[at]["fired"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|signal| signal["signal"] == "adoption-effectiveness")
            .collect()
    };
    assert_eq!(adopted(16).len(), 1, "{:?}", answers[16]);
    assert_eq!(adopted(16)[0]["reading"], "ineffective");
    let several = adopted(17);
    assert_eq!(several.len(), 2, "{:?}", answers[17]);
    assert!(
        several.iter().any(|signal| signal["facts"]["named"] == true
            && signal["facts"]["delivered"] == json!(["dlv-learning-ineffective"])),
        "{several:?}"
    );
    assert_eq!(answers[18]["unread"], json!(["repeated-failure"]));
    for copy in [seed, native, python] {
        std::fs::remove_dir_all(copy).unwrap();
    }
}

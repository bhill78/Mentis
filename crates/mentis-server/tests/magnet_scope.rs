//! `magnet_scope::decide` against `mentis.magnet.scope.why_not`, case for case, on one Brain built
//! as the Python suite builds a Magnet world (`support/magnet_scope_side.py`): a committed
//! collection batch, the Magnet's own Conversation, a managed exchange and one with a selected
//! reference, another Conversation; seven grants (conversation and synthesis exchanges, no
//! request, a Magnet with no definition, no id, a malformed id) × every operation a Magnet run may
//! call and some it may not, over in-scope and out-of-scope targets. Allowed where Python allows,
//! refused in Python's words where Python refuses, and Python's to decide only where this says it
//! forwards (the source reads, a reaction naming an anchor).

use std::path::{Path, PathBuf};
use std::process::Command;

use mentis_record::pyjson;
use mentis_record::write::{Writer, WriterConfig};
use mentis_server::magnet_scope::{Decision, Granted, decide};
use serde_json::Value;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

const SOURCE_READS: [&str; 5] = [
    "sources",
    "source_history",
    "source_links",
    "read_source",
    "search_sources",
];

#[test]
fn the_native_decision_is_python_s_case_for_case() {
    let scratch = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("magnet-scope-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).unwrap();
    let root = scratch.join("brain");
    let exe =
        std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON names the oracle");
    let made = Command::new(exe)
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .env("TMP", &scratch)
        .env("TEMP", &scratch)
        .arg(repo_root().join("crates/mentis-server/tests/support/magnet_scope_side.py"))
        .arg(&root)
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "Python: {}",
        String::from_utf8_lossy(&made.stderr)
    );
    let said: Value = serde_json::from_slice(&made.stdout).unwrap();
    let cases = said["cases"].as_array().unwrap().clone();
    assert!(cases.len() > 1000, "{}", cases.len());

    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let (mut allowed, mut refused, mut python) = (0, 0, 0);
    let mut wrong = Vec::new();
    for case in &cases {
        let args = pyjson::loads(&case["args"].to_string()).unwrap();
        let (scope, op) = (case["scope"].as_str().unwrap(), case["op"].as_str().unwrap());
        let expectation = case["expectation"].as_str().map(str::to_owned);
        let run = case["run"].as_str().map(str::to_owned);
        let (root_at, scope_at, op_at) = (root.clone(), scope.to_owned(), op.to_owned());
        let got = writer
            .run(move |tx| {
                let grant = Granted {
                    scope: &scope_at,
                    expectation: expectation.as_deref(),
                    run: run.as_deref(),
                };
                decide(tx, &root_at, &grant, &op_at, &args)
            })
            .unwrap();
        let expected = case["python"].as_str();
        let anchored = op == "react" && case["args"]["anchor"].is_string();
        match (&got, expected) {
            (Decision::Allowed, None) => allowed += 1,
            (Decision::Refused(why), Some(said)) if why == said => refused += 1,
            (Decision::Python(_), _)
                if (SOURCE_READS.contains(&op) && scope.starts_with("magnet:")) || anchored =>
            {
                python += 1
            }
            _ => wrong.push(format!(
                "{} {op} {}: Rust {got:?}, Python {expected:?}",
                case["grant"], case["args"]
            )),
        }
    }
    drop(writer);
    task.join();
    println!("{allowed} allowed, {refused} refused alike, {python} Python's to decide");
    assert!(
        wrong.is_empty(),
        "{} of {} differ:\n{}",
        wrong.len(),
        cases.len(),
        wrong.join("\n")
    );
    assert!(allowed > 100 && refused > 500, "the matrix exercises both answers");
    let _ = std::fs::remove_dir_all(&scratch);
}

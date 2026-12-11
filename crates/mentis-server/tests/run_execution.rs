//! `GET /api/runs/<run>/execution` (`mentis_server::run_execution`): a run's Execution Mode report
//! and the permission questions answered for it, on a Brain Python seeds. It replaces the retired
//! `GET /api/runs/<run>/consent`: the body carries no consent, effect, enforcement or operations.

use std::path::{Path, PathBuf};
use std::process::Command;

use mentis_record::pyjson::Py;
use mentis_record::write::{Writer, WriterConfig};
use mentis_server::run_execution;
use serde_json::{Value, json};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn python() -> Command {
    let exe =
        std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON names the oracle");
    let mut c = Command::new(exe);
    c.current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8");
    c
}

fn ran(mut command: Command) -> String {
    let done = command.output().unwrap();
    assert!(
        done.status.success(),
        "Python: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    String::from_utf8(done.stdout).unwrap()
}

#[test]
fn a_run_s_execution_and_answered_questions_are_read_without_consent() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("run-execution-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let root = dir.join("brain");
    let mut made = python();
    made.arg("-c")
        .arg("import sys\nfrom mentis.api import create_corpus\ncreate_corpus(sys.argv[1]).close()")
        .arg(&root);
    ran(made);
    let mut seed = python();
    seed.arg(repo_root().join("crates/mentis-server/tests/support/run_execution_side.py"))
        .args(["seed", root.to_str().unwrap()]);
    let ids: Value = serde_json::from_str(&ran(seed)).unwrap();
    let id = |key: &str| ids[key].as_str().unwrap().to_owned();

    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let read = |run: &str, held: &Py| -> Value {
        serde_json::from_str(&run_execution::get(&writer, &root, run, held).unwrap()).unwrap()
    };

    // The run with its Execution Mode recorded and three questions an earlier release answered.
    let one = read(&id("run1"), &Py::None);
    let mut keys: Vec<&str> = one.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["execution", "history", "run"], "{one}");
    assert_eq!(one["run"], json!(id("run1")));
    assert_eq!(one["execution"]["mode"], "sandboxed");
    assert_eq!(one["execution"]["source"], "selected");
    assert_eq!(one["execution"]["isolation"], "sandbox");
    assert_eq!(one["execution"]["mechanism"], "codex sandbox");
    assert_eq!(one["execution"]["applied_by_mars"], false);
    assert_eq!(one["execution"]["acknowledged"]["act"], json!(id("request")));
    let history = one["history"].as_array().unwrap();
    assert_eq!(history.len(), 3, "{one}");
    assert_eq!(
        history.iter().map(|q| q["form"].clone()).collect::<Vec<_>>(),
        [json!("frm-1"), json!("frm-2"), json!("frm-3")]
    );
    assert_eq!(history[1]["by"], "owner");
    assert_eq!(history[1]["answer"], "refused");
    assert_eq!(history[0]["operation"]["summary"], "run step 0");
    assert!(history[0]["id"].is_string() && history[0]["at"].is_number());

    // What MARS reported while the run is held here counts as applied.
    let held = mentis_record::pyjson::loads(
        &json!({"mode": "task", "execution_mode": {"name": "sandboxed", "isolation": "sandbox"}})
            .to_string(),
    )
    .unwrap();
    assert_eq!(read(&id("run1"), &held)["execution"]["applied_by_mars"], true);

    // A run with nothing recorded: no mode, nothing asked.
    let two = read(&id("run2"), &Py::None);
    assert_eq!(two["execution"]["mode"], Value::Null);
    assert_eq!(two["execution"]["isolation"], "none-reported");
    assert_eq!(two["history"], json!([]));

    // An ended run: what its end recorded MARS applied.
    let three = read(&id("run3"), &Py::None);
    assert_eq!(three["execution"]["mode"], "sandboxed");
    assert_eq!(three["execution"]["source"], "runtime-default");
    assert_eq!(three["execution"]["applied_by_mars"], true);

    // Not a run: refused, as before.
    for not_a_run in [id("request"), "opr-000000000000".to_owned()] {
        let (status, words) = run_execution::get(&writer, &root, &not_a_run, &Py::None).unwrap_err();
        assert_eq!(status, 400);
        assert!(words.ends_with("is not a recorded run"), "{words}");
    }
    drop(writer);
    task.join();
    std::fs::remove_dir_all(dir).unwrap();
}

//! A request addressed to a CLI Participant is run on that Participant's own runtime, or refused
//! before anything is selected (D2, 2026-12-11), as `session_identity.dispatch_refusal` decides.

use std::path::{Path, PathBuf};
use std::process::Command;

use mentis_record::write::{Writer, WriterConfig};
use mentis_server::mars::admission;
use serde_json::Value;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

#[test]
fn a_cli_participant_runs_on_its_own_runtime_or_is_refused_as_python_refuses_it() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("native-cli-participant-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let python =
        std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON names the oracle");
    let made = Command::new(python)
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .arg(repo_root().join("crates/mentis-server/tests/support/native_cli_participant_side.py"))
        .arg(&root)
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    let cases: Value = serde_json::from_slice(&made.stdout).unwrap();
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    for (name, case) in cases.as_object().unwrap() {
        let request = case["request"].as_str().unwrap();
        let authored = admission::read(&writer, &root, request).unwrap();
        assert_eq!(
            authored.cli_refused.is_some(),
            case["refused"].as_bool().unwrap(),
            "{name}: {:?}",
            authored.cli_refused
        );
        assert_eq!(
            authored.cli_refused.as_deref(),
            case["why"].as_str(),
            "{name}: the same words"
        );
        if name == "own runtime" {
            assert_eq!(authored.runtime.as_deref(), Some("claude"), "{name}");
            assert_eq!(
                authored.runtime_source.as_deref(),
                Some("participant-runtime"),
                "{name}"
            );
            assert!(authored.runtime_default.is_none(), "{name}: no preference");
        }
        if name == "an agent" {
            assert_eq!(authored.runtime, None, "{name}: selection's to choose");
        }
    }
    assert_eq!(cases.as_object().unwrap().len(), 5);
    drop(writer);
    task.join();
    std::fs::remove_dir_all(root).unwrap();
}

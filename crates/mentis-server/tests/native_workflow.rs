//! What a changed Workflow lets a run do, read natively and by Python over one record
//! (`conversation.workflow_change`): the refusal of a widened run, what a run is told, the
//! carrier's pending change and the authority compared.

use std::path::{Path, PathBuf};
use std::process::Command;

use mentis_record::write::{Writer, WriterConfig};
use mentis_server::mars::workflow;
use serde_json::Value;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

#[test]
fn a_changed_workflow_reads_as_python_reads_it() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("native-workflow-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let python =
        std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON names the oracle");
    let made = Command::new(python)
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .arg(repo_root().join("crates/mentis-server/tests/support/native_workflow_side.py"))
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
        let native = workflow::standing(&writer, request).unwrap();
        let native: Value = serde_json::from_str(&native.dumps()).unwrap();
        assert_eq!(native, case["python"], "case {name}");
    }
    // The cases say what they are meant to prove.
    let said = |case: &str, key: &str| cases[case]["python"][key].clone();
    assert!(said("plain", "line").is_null());
    for (name, case) in cases.as_object().unwrap() {
        assert!(case["python"]["snapshot"].get("consent").is_none(), "{name}");
    }
    assert!(said("owner_change", "pending").is_null());
    assert!(said("carrier_change", "pending").is_string());
    assert!(said("child_of_changed", "pending").is_string());
    assert!(said("carrier_then_granted", "pending").is_null());
    // Run consent was retired on 2026-12-10: an owner's historical consent-set authorises nothing.
    assert!(said("carrier_then_consent", "pending").is_string());
    for widened in ["widened", "widened_again"] {
        assert!(said(widened, "widened").is_string(), "{widened}");
    }
    for kept in ["carrier_change", "authorised_after", "equal", "consent_only"] {
        assert!(said(kept, "widened").is_null(), "{kept}");
    }
    drop(writer);
    task.join();
    std::fs::remove_dir_all(root).unwrap();
}

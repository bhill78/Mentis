//! The Persona a native run wears is the one the Python dispatcher gives it, read from the record:
//! a delegated child's is on its delegation, a chosen one on an earlier start.

use std::path::{Path, PathBuf};
use std::process::Command;

use mentis_record::write::{Writer, WriterConfig};
use mentis_server::mars::admission;
use serde_json::Value;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

#[test]
fn a_native_run_wears_the_persona_python_gives_it() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("native-persona-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let python =
        std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON names the oracle");
    let made = Command::new(python)
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .arg(repo_root().join("crates/mentis-server/tests/support/native_persona_side.py"))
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
    let mut worn = 0;
    for (name, case) in cases.as_object().unwrap() {
        let request = case["request"].as_str().unwrap();
        let authored = admission::read(&writer, &root, request).unwrap();
        assert_eq!(
            authored.persona.as_deref(),
            case["persona"].as_str(),
            "{name}"
        );
        worn += usize::from(authored.persona.is_some());
    }
    assert_eq!(worn, 5, "the seed wears five Personas");
    drop(writer);
    task.join();
    std::fs::remove_dir_all(root).unwrap();
}

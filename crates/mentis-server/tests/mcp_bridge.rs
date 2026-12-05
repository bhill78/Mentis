//! `mentis-mcp` against `mentis.worker.serve`: the same stdin, the same recording door, and the same
//! bytes out and requests in (`support/mcp_bridge_side.py`). Fresh `uuid4` keys are numbered by order
//! of appearance and each run's scratch is named `<work>` (at every level of JSON encoding it
//! appears in, so a Windows path's escaped backslashes too); nothing else is normalised.
//!
//! The oracle is the Python that has this clone's `mentis` importable: `MENTIS_PARITY_PYTHON`, else
//! `python3`. It needs no Brain and no fixtures.

use std::path::{Path, PathBuf};
use std::process::Command;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn python() -> Command {
    let exe = std::env::var_os("MENTIS_PARITY_PYTHON")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(if cfg!(windows) { "python" } else { "python3" }));
    let mut c = Command::new(exe);
    c.current_dir(repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8");
    c
}

#[test]
fn the_rust_bridge_says_what_the_python_bridge_says() {
    let work = std::env::temp_dir().join(format!("mentis-mcp-parity-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).unwrap();
    let script = repo_root().join("crates/mentis-server/tests/support/mcp_bridge_side.py");
    let done = python()
        .arg(script)
        .arg(env!("CARGO_BIN_EXE_mentis-mcp"))
        .arg(&work)
        .output()
        .expect("the oracle's Python starts");
    assert!(
        done.status.success(),
        "the oracle failed: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&done.stdout).expect("a JSON report");
    let mut differ = Vec::new();
    let mut lines = 0;
    for (name, both) in report.as_object().unwrap() {
        let (py, rs) = (&both["python"], &both["rust"]);
        for part in ["stdout", "requests", "outbox"] {
            let (a, b) = (py[part].as_str().unwrap(), rs[part].as_str().unwrap());
            if part == "stdout" {
                lines += a.lines().count();
            }
            if a != b {
                let at = a
                    .lines()
                    .zip(b.lines())
                    .position(|(x, y)| x != y)
                    .unwrap_or(a.lines().count().min(b.lines().count()));
                differ.push(format!(
                    "{name} {part}, line {at}:\n  python {}\n  rust   {}\n  (rust stderr: {})",
                    a.lines().nth(at).unwrap_or("<end>"),
                    b.lines().nth(at).unwrap_or("<end>"),
                    rs["stderr"].as_str().unwrap_or("")
                ));
            }
        }
        assert_eq!(
            rs["exit"], 0,
            "{name}: the Rust bridge exits cleanly at the end of stdin"
        );
    }
    // accept6 D1: each bridge's return_artifact reaches the door with its op_key (the native door
    // refuses a return without one), and the file it read is returned, not refused.
    let arts = &report["worker-artifacts"];
    for side in ["python", "rust"] {
        let seen: serde_json::Value =
            serde_json::from_str(arts[side]["requests"].as_str().unwrap()).unwrap();
        let returns: Vec<_> = seen
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r["op"] == "return_artifact")
            .collect();
        assert!(!returns.is_empty(), "{side}: a return reached the door");
        for r in returns {
            assert!(
                r["args"]["op_key"].as_str().is_some_and(|k| !k.trim().is_empty()),
                "{side}: a return_artifact reached the door without its op_key: {r}"
            );
        }
        let out = arts[side]["stdout"].as_str().unwrap();
        assert!(
            !out.contains("a write with no op_key"),
            "{side}: the door refused a return for want of its op_key"
        );
        assert!(out.contains("\\\"returned\\\": true"), "{side}: a return was answered");
    }
    let _ = std::fs::remove_dir_all(&work);
    println!("{lines} answer lines compared byte for byte");
    assert!(differ.is_empty(), "{}", differ.join("\n\n"));
}

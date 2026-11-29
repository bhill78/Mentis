use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

use mentis_install::{Configuration, Layout, Mode};
use mentis_record::{Brain, BrainOpener, RecordReader};

fn root() -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let root = std::env::temp_dir().join(format!(
        "mentis-install-brain-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&root).unwrap();
    root
}

#[test]
fn installed_configuration_creates_a_brain_without_python() {
    let root = root();
    let config = Configuration::new(
        Mode::Standalone,
        Layout::new(
            root.join("app"),
            Some(root.join("config")),
            Some(root.join("data")),
            false,
        )
        .unwrap(),
        None,
        8760,
        None,
        None,
    )
    .unwrap();
    config.write().unwrap();
    let made = Command::new(env!("CARGO_BIN_EXE_mentis"))
        .args(["brain", "create", "--config"])
        .arg(config.layout.config_file())
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    let reader = Brain::open(&config.brain().unwrap()).unwrap();
    assert_eq!(
        made.stdout.strip_suffix(b"\n").unwrap(),
        reader.corpus_id().as_bytes()
    );
    drop(reader);

    let backup = root.join("backup");
    let made = Command::new(env!("CARGO_BIN_EXE_mentis"))
        .args(["backup", "create", "--config"])
        .arg(config.layout.config_file())
        .args(["--dest"])
        .arg(&backup)
        .arg("--portable")
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    let made: serde_json::Value = serde_json::from_slice(&made.stdout).unwrap();
    assert_eq!(made["kind"], "portable");
    let checked = Command::new(env!("CARGO_BIN_EXE_mentis"))
        .args(["backup", "verify", "--backup"])
        .arg(&backup)
        .output()
        .unwrap();
    assert!(checked.status.success());
    let checked: serde_json::Value = serde_json::from_slice(&checked.stdout).unwrap();
    assert_eq!(
        (checked["usable"].as_bool(), checked["intact"].as_bool()),
        (Some(true), Some(true))
    );
}

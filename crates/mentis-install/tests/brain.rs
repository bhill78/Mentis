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
    let answer: serde_json::Value = serde_json::from_slice(&made.stdout).unwrap();
    assert_eq!(answer["corpus_id"], reader.corpus_id());
    assert!(answer["owner"].as_str().unwrap().starts_with("ent-"));
    assert!(answer["conversation"].as_str().unwrap().starts_with("ent-"));
    let mut scope = reader
        .read_scope(mentis_record::ReadClass::Foreground)
        .unwrap();
    let mut usable = None;
    scope
        .query(
            "SELECT COUNT(*) FROM entry WHERE (def_name = 'participant' OR def_name = 'conversation') AND family = 'entry'",
            &[],
            &mut |row| {
                usable = row.value(0)?.integer();
                Ok(mentis_record::Flow::Stop)
            },
        )
        .unwrap();
    assert_eq!(usable, Some(2));
    drop(scope);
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

    let restored = root.join("restored-brain");
    let planned = Command::new(env!("CARGO_BIN_EXE_mentis"))
        .args(["backup", "restore-plan", "--backup"])
        .arg(&backup)
        .args(["--brain"])
        .arg(&restored)
        .output()
        .unwrap();
    assert!(planned.status.success());
    let planned: serde_json::Value = serde_json::from_slice(&planned.stdout).unwrap();
    let restored_answer = Command::new(env!("CARGO_BIN_EXE_mentis"))
        .args(["backup", "restore", "--backup"])
        .arg(&backup)
        .args(["--brain"])
        .arg(&restored)
        .args(["--confirm", planned["digest"].as_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        restored_answer.status.success(),
        "{}",
        String::from_utf8_lossy(&restored_answer.stderr)
    );
    assert_eq!(
        Brain::open(&restored).unwrap().corpus_id(),
        planned["corpus_id"].as_str().unwrap()
    );
}

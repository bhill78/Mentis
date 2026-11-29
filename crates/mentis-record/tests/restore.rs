mod support;

use std::fs;
use std::process::Command;

use mentis_record::write::{ActRecord, Writer, WriterConfig};
use mentis_record::{
    BackupKind, Brain, BrainOpener, ChainVerifier, Chains, Flow, ReadClass, RecordReader,
    create_backup, discard_quarantine, plan_restore, restore_backup, resume_restore,
};

use support::scratch_dir;

fn beside(root: &std::path::Path, suffix: &str) -> std::path::PathBuf {
    root.with_file_name(format!(
        "{}-{suffix}",
        root.file_name().unwrap().to_string_lossy()
    ))
}

#[test]
fn a_portable_backup_restores_to_a_new_location_and_keeps_its_quarantine() {
    let source = scratch_dir("restore-new-source");
    Brain::create(&source).unwrap();
    fs::create_dir_all(source.join("presentation")).unwrap();
    fs::write(source.join("presentation/view.json"), b"view").unwrap();
    let backup = beside(&source, "portable");
    create_backup(&source, &backup, BackupKind::Portable).unwrap();
    let target = beside(&source, "restored");
    let plan = plan_restore(&target, &backup).unwrap();
    assert_eq!(plan.mode, "new-location");
    assert!(restore_backup(&target, &backup, "wrong").is_err());
    assert!(!target.exists());

    let done = restore_backup(&target, &backup, &plan.digest).unwrap();
    assert!(done.quarantine.is_dir());
    assert!(done.quarantine.join("RESTORE.json").is_file());
    assert!(!target.join(".mentis.restoring").exists());
    assert_eq!(
        fs::read(target.join("presentation/view.json")).unwrap(),
        b"view"
    );
    let reader = Brain::open(&target).unwrap();
    assert_eq!(reader.corpus_id(), plan.corpus_id);
    assert!(Chains.verify_report(&reader).unwrap().intact());
}

#[test]
fn only_a_finished_explicitly_confirmed_quarantine_can_be_discarded() {
    let source = scratch_dir("restore-discard-source");
    Brain::create(&source).unwrap();
    let backup = beside(&source, "discard-backup");
    create_backup(&source, &backup, BackupKind::Portable).unwrap();
    let target = beside(&source, "discard-target");
    let plan = plan_restore(&target, &backup).unwrap();
    let done = restore_backup(&target, &backup, &plan.digest).unwrap();

    assert!(discard_quarantine(&target, &done.restore_id, "wrong").is_err());
    assert!(done.quarantine.is_dir());
    assert!(discard_quarantine(&target, "../escape", "../escape").is_err());
    assert!(done.quarantine.is_dir());

    let intent_path = done.quarantine.join("RESTORE.json");
    let mut intent: serde_json::Value =
        serde_json::from_slice(&fs::read(&intent_path).unwrap()).unwrap();
    intent.as_object_mut().unwrap().remove("complete");
    fs::write(&intent_path, serde_json::to_vec_pretty(&intent).unwrap()).unwrap();
    assert!(discard_quarantine(&target, &done.restore_id, &done.restore_id).is_err());
    assert!(done.quarantine.is_dir());

    intent["complete"] = serde_json::Value::Bool(true);
    fs::write(&intent_path, serde_json::to_vec_pretty(&intent).unwrap()).unwrap();
    let discarded = discard_quarantine(&target, &done.restore_id, &done.restore_id).unwrap();
    assert_eq!(discarded.quarantine, done.quarantine);
    assert!(!done.quarantine.exists());
    assert!(target.join("corpus.db").is_file());
}

#[test]
fn a_changed_target_makes_the_confirmed_plan_stale_and_replace_moves_it_aside() {
    let root = scratch_dir("restore-replace");
    Brain::create(&root).unwrap();
    fs::create_dir_all(root.join("instances")).unwrap();
    fs::write(root.join("instances/state"), b"before").unwrap();
    let backup = beside(&root, "before");
    create_backup(&root, &backup, BackupKind::Portable).unwrap();
    let stale = plan_restore(&root, &backup).unwrap();

    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    writer
        .append_act(ActRecord {
            id: "opr-afterbackup1".into(),
            at: 2_000_000_000.0,
            actor: "owner".into(),
            act: "after-backup".into(),
            about: Some(mentis_record::pyjson::Py::List(vec![])),
            detail: Some(mentis_record::pyjson::Py::Dict(vec![])),
            ..ActRecord::default()
        })
        .unwrap();
    drop(writer);
    task.join();
    fs::write(root.join("instances/state"), b"after").unwrap();
    let refused = restore_backup(&root, &backup, &stale.digest).unwrap_err();
    assert!(refused.to_string().contains("--confirm"));
    assert!(!root.join(".mentis.restoring").exists());

    let current = plan_restore(&root, &backup).unwrap();
    let done = restore_backup(&root, &backup, &current.digest).unwrap();
    assert_eq!(fs::read(root.join("instances/state")).unwrap(), b"before");
    assert_eq!(
        fs::read(done.quarantine.join("instances/state")).unwrap(),
        b"after"
    );
    assert!(done.quarantine.join("corpus.db").is_file());
    let reader = Brain::open(&root).unwrap();
    assert!(Chains.verify_report(&reader).unwrap().intact());
    drop(reader);
    let resumed = resume_restore(&root, &done.restore_id, false).unwrap();
    assert_eq!(resumed.operational, done.operational);

    resume_restore(&root, &done.restore_id, true).unwrap();
    assert_eq!(fs::read(root.join("instances/state")).unwrap(), b"after");
    assert!(!root.join(".mentis.restoring").exists());
    let reader = Brain::open(&root).unwrap();
    let mut scope = reader.read_scope(ReadClass::Foreground).unwrap();
    let mut after = 0;
    scope
        .query(
            "SELECT COUNT(*) FROM operational WHERE act = 'after-backup'",
            &[],
            &mut |row| {
                after = row.value(0)?.integer().unwrap_or(0);
                Ok(Flow::Stop)
            },
        )
        .unwrap();
    assert_eq!(after, 1);
    drop(scope);
    assert!(Chains.verify_report(&reader).unwrap().intact());
}

#[test]
fn python_accepts_the_rust_restored_brain() {
    let Some(python) = std::env::var_os("MENTIS_PARITY_PYTHON") else {
        eprintln!("skipped: MENTIS_PARITY_PYTHON is not set");
        return;
    };
    let source = scratch_dir("restore-python");
    Brain::create(&source).unwrap();
    let backup = beside(&source, "backup");
    create_backup(&source, &backup, BackupKind::Portable).unwrap();
    let target = beside(&source, "target");
    let plan = plan_restore(&target, &backup).unwrap();
    restore_backup(&target, &backup, &plan.digest).unwrap();
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let checked = Command::new(python)
        .current_dir(repo)
        .args([
            "-c",
            "import json,sys; from mentis.spine import backup as b; m=json.load(open(sys.argv[2]+'/BACKUP.json')); p=b._verify_restored(sys.argv[1],m); print(p); raise SystemExit(bool(p))",
        ])
        .arg(&target)
        .arg(&backup)
        .output()
        .unwrap();
    assert!(
        checked.status.success(),
        "Python refused Rust's restore:\n{}\n{}",
        String::from_utf8_lossy(&checked.stdout),
        String::from_utf8_lossy(&checked.stderr)
    );
}

#[test]
fn rust_restores_a_python_portable_backup() {
    let Some(python) = std::env::var_os("MENTIS_PARITY_PYTHON") else {
        eprintln!("skipped: MENTIS_PARITY_PYTHON is not set");
        return;
    };
    let source = scratch_dir("restore-from-python");
    Brain::create(&source).unwrap();
    let backup = beside(&source, "python-backup");
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let made = Command::new(&python)
        .current_dir(repo)
        .args([
            "-c",
            "import sys; from mentis.spine.backup import backup; backup(sys.argv[1],sys.argv[2],portable=True)",
        ])
        .arg(&source)
        .arg(&backup)
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    let target = beside(&source, "from-python");
    let plan = plan_restore(&target, &backup).unwrap();
    restore_backup(&target, &backup, &plan.digest).unwrap();
    let reader = Brain::open(&target).unwrap();
    assert!(Chains.verify_report(&reader).unwrap().intact());
}

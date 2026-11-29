mod support;

use std::fs;
use std::process::Command;

use mentis_record::{BackupKind, Brain, create_backup, verify_backup};
use sha2::{Digest, Sha256};

use support::scratch_dir;

fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn stored(root: &std::path::Path, digest: &str) -> std::path::PathBuf {
    root.join("artifacts/sha256")
        .join(&digest[..2])
        .join(digest)
}

fn beside(root: &std::path::Path, suffix: &str) -> std::path::PathBuf {
    root.with_file_name(format!(
        "{}-{suffix}",
        root.file_name().unwrap().to_string_lossy()
    ))
}

#[test]
fn local_and_portable_backups_use_the_existing_manifest_contract() {
    let root = scratch_dir("rust-backup-brain");
    Brain::create(&root).unwrap();
    fs::create_dir_all(root.join("instances")).unwrap();
    fs::write(root.join("instances/node.json"), b"node state").unwrap();
    fs::write(
        root.join("mentis-corpus.json"),
        br#"{"corpus_id":"marker-corpus"}"#,
    )
    .unwrap();
    let blob = b"an unnamed stored file";
    let blob_digest = digest(blob);
    let blob_path = stored(&root, &blob_digest);
    fs::create_dir_all(blob_path.parent().unwrap()).unwrap();
    fs::write(&blob_path, blob).unwrap();
    fs::create_dir_all(root.join("artifacts/sha256/not-a-digest")).unwrap();
    fs::write(
        root.join("artifacts/sha256/not-a-digest/evidence"),
        b"kept only live",
    )
    .unwrap();

    let local = beside(&root, "local-backup");
    let made = create_backup(&root, &local, BackupKind::LocalRecovery).unwrap();
    assert_eq!(made.unnamed_stored_files, 0);
    assert!(!local.join("artifacts").exists());
    let checked = verify_backup(&local, Some(&root)).unwrap();
    assert!(checked.usable && checked.intact, "{checked:?}");
    assert_eq!(
        fs::read(local.join("instances/node.json")).unwrap(),
        b"node state"
    );

    let portable = beside(&root, "portable-backup");
    let made = create_backup(&root, &portable, BackupKind::Portable).unwrap();
    assert_eq!(made.unnamed_stored_files, 1);
    assert_eq!(fs::read(stored(&portable, &blob_digest)).unwrap(), blob);
    assert!(
        !portable
            .join("artifacts/sha256/not-a-digest/evidence")
            .exists()
    );
    let checked = verify_backup(&portable, None).unwrap();
    assert!(checked.usable && checked.intact, "{checked:?}");
}

#[test]
fn python_accepts_both_rust_backup_kinds() {
    let Some(python) = std::env::var_os("MENTIS_PARITY_PYTHON") else {
        eprintln!("skipped: MENTIS_PARITY_PYTHON is not set");
        return;
    };
    let root = scratch_dir("rust-backup-python");
    Brain::create(&root).unwrap();
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    for kind in [BackupKind::LocalRecovery, BackupKind::Portable] {
        let backup = beside(
            &root,
            match kind {
                BackupKind::LocalRecovery => "python-local",
                BackupKind::Portable => "python-portable",
            },
        );
        create_backup(&root, &backup, kind).unwrap();
        let checked = Command::new(&python)
            .current_dir(repo)
            .args([
                "-c",
                "import sys; from mentis.spine.backup import verify_backup; r=verify_backup(sys.argv[1], brain=sys.argv[2]); print(r); raise SystemExit(0 if r['usable'] and r['intact'] else 1)",
            ])
            .arg(&backup)
            .arg(&root)
            .output()
            .unwrap();
        assert!(
            checked.status.success(),
            "Python refused {kind:?}:\n{}\n{}",
            String::from_utf8_lossy(&checked.stdout),
            String::from_utf8_lossy(&checked.stderr)
        );
    }
}

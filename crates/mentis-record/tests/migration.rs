mod support;

use std::process::Command;

use mentis_record::{Brain, BrainOpener, migrate};
use support::scratch_dir;

#[test]
fn rust_migrates_a_python_version_one_brain_and_python_accepts_it() {
    let Some(python) = std::env::var_os("MENTIS_PARITY_PYTHON") else {
        eprintln!("skipped: MENTIS_PARITY_PYTHON is not set");
        return;
    };
    let root = scratch_dir("rust-migration-python-parity");
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let made = Command::new(&python)
        .current_dir(repo)
        .args(["-c", "import sys; from mentis.spine import migrations as m; r=m.create_brain(sys.argv[1], ms=(m.ADOPT,)); print(r)"])
        .arg(&root)
        .output().unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );

    let changed = migrate(&root).unwrap();
    assert_eq!(changed.from_version, 1);
    assert_eq!(changed.to_version, 10);
    assert_eq!(
        changed.applied,
        [
            "0002-erasure",
            "0003-operational-act-index",
            "0004-entry-fts",
            "0005-entry-fts-plan",
            "0006-entry-fts-upkeep",
            "0007-recall-index",
            "0008-find-grams",
            "0009-find-grams-split",
            "0010-delivery-conversation-index"
        ]
    );
    Brain::open(&root).unwrap();

    let checked = Command::new(python)
        .current_dir(repo)
        .args(["-c", "import sys; from mentis.spine.migrations import verify; r=verify(sys.argv[1]); print(r['explain']); raise SystemExit(0 if r['ok'] and r['status']['version']==10 and r['chain']['intact'] and not r['missing_indexes'] else 1)"])
        .arg(&root)
        .output().unwrap();
    assert!(
        checked.status.success(),
        "Python refused Rust migration:\n{}\n{}",
        String::from_utf8_lossy(&checked.stdout),
        String::from_utf8_lossy(&checked.stderr)
    );

    let again = migrate(&root).unwrap();
    assert!(again.applied.is_empty());
    assert_eq!((again.from_version, again.to_version), (10, 10));
}

mod support;

use std::process::Command;

use mentis_record::write::{Writer, WriterConfig};
use mentis_record::{Brain, BrainOpener, ChainVerifier, Chains, Flow, ReadClass, RecordReader};

use support::scratch_dir;

#[test]
fn rust_creates_a_current_open_writable_brain() {
    let root = scratch_dir("new-brain");
    let created = Brain::create(&root).unwrap();
    assert_eq!(created.version, 10);

    let reader = Brain::open(&root).unwrap();
    assert_eq!(reader.corpus_id(), created.corpus_id);
    let mut scope = reader.read_scope(ReadClass::Foreground).unwrap();
    let mut ledger = None;
    scope
        .query(
            "SELECT COUNT(*), MIN(seq), MAX(seq) FROM schema_migration",
            &[],
            &mut |row| {
                ledger = Some((
                    row.value(0)?.integer(),
                    row.value(1)?.integer(),
                    row.value(2)?.integer(),
                ));
                Ok(Flow::Stop)
            },
        )
        .unwrap();
    assert_eq!(ledger, Some((Some(10), Some(1), Some(10))));
    drop(scope);
    assert!(Chains.verify_report(&reader).unwrap().intact());
    drop(reader);

    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    assert_eq!(writer.corpus_id(), created.corpus_id);
    drop(writer);
    task.join();
}

#[test]
fn creation_is_explicit_and_refuses_an_existing_brain() {
    let root = scratch_dir("new-brain-exists");
    let first = Brain::create(&root).unwrap();
    let refused = Brain::create(&root).unwrap_err();
    assert!(refused.to_string().contains("already exists"));
    assert_eq!(Brain::open(&root).unwrap().corpus_id(), first.corpus_id);
}

#[test]
fn python_accepts_the_rust_schema_ledger_evidence_and_chain() {
    let Some(python) = std::env::var_os("MENTIS_PARITY_PYTHON") else {
        eprintln!("skipped: MENTIS_PARITY_PYTHON is not set");
        return;
    };
    let root = scratch_dir("new-brain-python-parity");
    Brain::create(&root).unwrap();
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let checked = Command::new(python)
        .current_dir(repo)
        .args([
            "-c",
            "import sys; from mentis.spine.migrations import verify; r=verify(sys.argv[1]); print(r['explain']); raise SystemExit(0 if r['ok'] and r['status']['version']==10 and r['chain']['intact'] and not r['missing_indexes'] else 1)",
        ])
        .arg(&root)
        .output()
        .unwrap();
    assert!(
        checked.status.success(),
        "Python refused Rust's new Brain:\n{}\n{}",
        String::from_utf8_lossy(&checked.stdout),
        String::from_utf8_lossy(&checked.stderr)
    );
}

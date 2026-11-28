//! The Rust reader opens a Brain a later release migrated when every ledger row's
//! `min_reader` is at most this build's version (Python's gate, `migrations.status_of`), and refuse
//! it otherwise. The Brains are made by `tests/_later_migration.py`, as Python's test makes them.

mod support;

use mentis_record::{Brain, BrainOpener, OpenRefused, READER_VERSION};
use support::{repo_root, run_python, scratch_dir};

fn later(name: &str, min_reader: i64) -> std::path::PathBuf {
    let root = scratch_dir(name).join("brain");
    let script = repo_root().join("tests").join("_later_migration.py");
    run_python(
        "import runpy, sys\nsys.argv = sys.argv[1:]\nrunpy.run_path(sys.argv[0], run_name='__main__')",
        &[script.to_str().unwrap(), root.to_str().unwrap(), &min_reader.to_string()],
    );
    root
}

#[test]
fn a_later_additive_migration_this_reader_may_use_opens() {
    let root = later("additive-ok", READER_VERSION);
    assert!(Brain::open(&root).is_ok(), "{:?}", Brain::open(&root).err());
}

#[test]
fn a_later_migration_needing_a_newer_reader_is_refused() {
    let root = later("additive-newer", READER_VERSION + 1);
    assert!(matches!(Brain::open(&root), Err(OpenRefused::UnsupportedSchema { .. })));
}

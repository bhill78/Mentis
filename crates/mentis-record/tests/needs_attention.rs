//! `migrations.inspect` in Rust (`inspect.rs`), against Python's on doctored copies of a seeded
//! Brain, one per check (`needs_attention.py`): the same state and words; the writer, an upgrade
//! and Python's server refuse the same Brains; reads go on; and a healthy Brain stays writable.

mod support;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use mentis_record::write::{Writer, WriterConfig, WriterRefused};
use mentis_record::{
    BackupKind, Brain, BrainOpener, EVIDENCE_SQL, LEDGER, MigrationRefused, OpenRefused,
    SchemaState, create_backup, migrate, required_triggers, schema_status,
};
use rusqlite::Connection;
use serde_json::Value;
use support::{repo_root, run_python, scratch_dir};

fn oracle(scratch: &Path) -> Vec<Value> {
    let script = repo_root().join("crates/mentis-record/tests/needs_attention.py");
    let out = run_python(
        "import runpy, sys\nsys.argv = sys.argv[1:]\nrunpy.run_path(sys.argv[0], run_name='__main__')",
        &[script.to_str().unwrap(), scratch.to_str().unwrap()],
    );
    serde_json::from_str(out.lines().last().unwrap()).unwrap()
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect()
}

fn opens(root: &Path) -> Result<(), WriterRefused> {
    let (writer, task) = Writer::open(root, WriterConfig::default())?;
    drop(writer);
    task.join();
    Ok(())
}

/// What `check_ledger` refused before this: still refused, in its own words.
const LEDGER_REFUSED: [&str; 5] = [
    "ledger-checksum",
    "ledger-id",
    "ledger-empty",
    "ledger-gone-new-mirror",
    "ledger-gone-unadopted",
];

#[test]
fn every_check_matches_python_and_decides_the_writer() {
    let scratch = scratch_dir("needs-attention");
    let cases = oracle(&scratch);
    let mut attention = 0;
    for case in &cases {
        let name = case["name"].as_str().unwrap();
        let root = PathBuf::from(case["root"].as_str().unwrap());
        let shown = root.display().to_string();
        let status = schema_status(&root).unwrap_or_else(|why| panic!("{name}: {why}"));
        assert_eq!(status.state.name(), case["state"].as_str().unwrap(), "{name}");
        assert_eq!(status.problems, strings(&case["problems"]), "{name}");
        assert_eq!(status.warnings, strings(&case["warnings"]), "{name}");
        assert_eq!(status.version, case["version"].as_i64(), "{name}");
        assert_eq!(status.min_reader, case["min_reader"].as_i64(), "{name}");
        assert_eq!(Some(status.user_version), case["user_version"].as_i64(), "{name}");
        assert_eq!(Some(status.legacy_open), case["legacy_open"].as_bool(), "{name}");
        assert_eq!(case["read"], Value::Null, "{name}: Python reads it");

        let needs = status.state == SchemaState::NeedsAttention;
        if LEDGER_REFUSED.contains(&name) {
            assert!(
                matches!(
                    opens(&root),
                    Err(WriterRefused::Open(OpenRefused::UnsupportedSchema { .. }))
                ),
                "{name}"
            );
            continue;
        }
        // reads go on, as Python's read-only open does
        assert!(Brain::open(&root).is_ok(), "{name}: {:?}", Brain::open(&root).err());
        if needs {
            attention += 1;
            let words = case["explain"].as_str().unwrap();
            assert_eq!(status.needs_attention(&shown).as_deref(), Some(words), "{name}");
            // Python's server refuses to start in these words; so does the writer
            assert_eq!(
                case["server"].as_str().unwrap(),
                format!("BrainNotWritable: {words}"),
                "{name}"
            );
            let refused = opens(&root).expect_err(name);
            assert!(
                matches!(refused, WriterRefused::Open(OpenRefused::NeedsAttention { .. })),
                "{name}: {refused:?}"
            );
            assert_eq!(refused.to_string(), words, "{name}");
        } else {
            opens(&root).unwrap_or_else(|why| panic!("{name} is writable: {why}"));
        }
        // an upgrade refuses what Python's does, in the same words
        if let Some(spare) = case["apply_root"].as_str() {
            let outcome = migrate(Path::new(spare));
            if needs {
                let why = outcome.expect_err(name);
                assert!(matches!(why, MigrationRefused::NeedsAttention { .. }), "{name}: {why:?}");
                assert_eq!(format!("MigrationRefused: {why}"), case["apply"].as_str().unwrap());
            } else if status.legacy_open {
                // both refuse a legacy open until it is reconciled
                assert!(matches!(outcome, Err(MigrationRefused::Unsupported { .. })), "{name}: {outcome:?}");
                assert!(case["apply"].as_str().unwrap().starts_with("MigrationRefused:"));
            } else {
                assert!(outcome.is_ok(), "{name}: {outcome:?}");
            }
        }
    }
    // each doctoring that should break a Brain did
    assert_eq!(attention, 23, "cases that need attention");
    let state = |name: &str| {
        cases.iter().find(|c| c["name"] == name).unwrap()["state"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert_eq!(state("healthy"), "open");
    assert_eq!(state("evidence-seq-float"), "open");
    assert_eq!(state("legacy-open-harmless"), "open-with-warning");
    assert_eq!(state("older"), "needs-migrate");
}

/// The owner can still back up a Brain that needs attention, and the backup says what it is, as
/// Python's does and reads it.
#[test]
fn a_brain_that_needs_attention_is_still_backed_up() {
    let root = scratch_dir("attention-backup").join("brain");
    Brain::create(&root).unwrap();
    Connection::open(root.join("corpus.db"))
        .unwrap()
        .execute_batch("DROP TRIGGER entry_no_delete;")
        .unwrap();
    assert!(opens(&root).is_err());
    let dest = scratch_dir("attention-backup-dest").join("copy");
    create_backup(&root, &dest, BackupKind::LocalRecovery).unwrap();
    let manifest: Value =
        serde_json::from_slice(&std::fs::read(dest.join("BACKUP.json")).unwrap()).unwrap();
    assert_eq!(manifest["ledger"]["state"], "needs-attention");
    assert_eq!(manifest["ledger"]["version"], LEDGER.len() as i64);
    let said = run_python(
        "import sys, json\nfrom mentis.spine import backup\n\
         r = backup.verify_backup(sys.argv[1], brain=sys.argv[2])\n\
         print(json.dumps([r['problems'], r.get('ledger_state')]))",
        &[dest.to_str().unwrap(), root.to_str().unwrap()],
    );
    let said: Value = serde_json::from_str(said.trim()).unwrap();
    assert_eq!(said[1], "needs-attention", "{said}");
    assert!(
        !said[0].to_string().contains("ledger reads version"),
        "{said}"
    );
}

/// A new Brain from `new_brain.sql`, and one upgraded through every migration, stay writable and
/// Python agrees.
#[test]
fn new_and_upgraded_brains_stay_writable() {
    let new = scratch_dir("attention-new").join("brain");
    Brain::create(&new).unwrap();
    let upgraded = scratch_dir("attention-upgraded").join("brain");
    run_python(
        "import sys\nfrom mentis.spine import migrations as M\n\
         M.create_brain(sys.argv[1], ms=(M.ADOPT,))",
        &[upgraded.to_str().unwrap()],
    );
    migrate(&upgraded).unwrap();
    for root in [new, upgraded] {
        let status = schema_status(&root).unwrap();
        assert_eq!(status.state, SchemaState::Open, "{:?}", status.problems);
        opens(&root).unwrap();
        let said = run_python(
            "import sys\nfrom mentis.spine import migrations as M\n\
             st = M.status_of(sys.argv[1]); print(st.state, len(st.problems))",
            &[root.to_str().unwrap()],
        );
        assert_eq!(said.trim(), "open 0");
    }
}

#[test]
fn requires_the_triggers_python_requires() {
    let said = run_python(
        "import json\nfrom mentis.spine import migrations as M\n\
         print(json.dumps([list(M.required_triggers([{'id': m.id} for m in M.MIGRATIONS[:n]])) \
         for n in range(1, len(M.MIGRATIONS) + 1)]))",
        &[],
    );
    let python: Vec<Vec<String>> = serde_json::from_str(said.trim()).unwrap();
    for (held, want) in python.iter().enumerate() {
        let ids: Vec<&str> = LEDGER[..=held].iter().map(|(id, _)| *id).collect();
        assert_eq!(&required_triggers(&ids), want, "through {}", ids[held]);
    }
}

/// The evidence is read by index: the check costs the number of migrations, not the history.
#[test]
fn the_check_does_not_grow_with_history() {
    let root = scratch_dir("attention-history").join("brain");
    Brain::create(&root).unwrap();
    let mut conn = Connection::open(root.join("corpus.db")).unwrap();
    let plan: Vec<String> = conn
        .prepare(&format!("EXPLAIN QUERY PLAN {EVIDENCE_SQL}"))
        .unwrap()
        .query_map(["schema-migrated"], |row| row.get(3))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert!(
        plan.iter().any(|line| line.contains("idx_operational_act")),
        "{plan:?}"
    );
    let grow = |conn: &Connection, from: i64, to: i64| {
        conn.execute_batch(&format!(
            "WITH RECURSIVE n(i) AS (SELECT {from} UNION ALL SELECT i+1 FROM n WHERE i<{to}) \
             INSERT INTO operational (seq, id, at, actor, act, about, detail, prev_hash, hash) \
             SELECT 1000+i, printf('opr-%012d', i), 1.0, 'mentis', 'probe', '[]', '{{}}', 'x', 'x' \
             FROM n;"
        ))
        .unwrap();
    };
    let steps = |conn: &mut Connection| {
        let count = Arc::new(AtomicU64::new(0));
        let seen = Arc::clone(&count);
        conn.progress_handler(1, Some(move || {
            seen.fetch_add(1, Ordering::Relaxed);
            false
        }))
        .unwrap();
        let found = conn
            .prepare(EVIDENCE_SQL)
            .unwrap()
            .query_map(["schema-migrated"], |row| row.get::<_, String>(0))
            .unwrap()
            .count();
        conn.progress_handler(0, None::<fn() -> bool>).unwrap();
        assert_eq!(found, LEDGER.len());
        count.load(Ordering::Relaxed)
    };
    grow(&conn, 1, 1_000);
    let small = steps(&mut conn);
    grow(&conn, 1_001, 10_000);
    assert_eq!(steps(&mut conn), small, "VM steps at tenfold history");
}

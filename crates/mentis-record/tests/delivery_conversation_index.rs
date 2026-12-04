//! `0010-delivery-conversation-index`: a Conversation's deliveries (what its permanent deletion
//! erases) are a SEARCH by `idx_delivery_conversation`, on a Brain Python makes, one Rust makes and
//! one Rust migrates. The step is index-only: idempotent, safe to run again after an interruption,
//! no reader raised (a release that knows only 0009 still opens and writes the Brain), and its cost
//! on a production-shaped Brain is measured.

mod support;

use std::path::{Path, PathBuf};
use std::time::Instant;

use mentis_record::{Brain, BrainOpener, Flow, Param, ReadClass, RecordReader, brain_verify, migrate};
use rusqlite::{Connection, params};
use support::{run_python, scratch_dir};

const DELIVERIES: &str = "SELECT id FROM delivery WHERE conversation = ?1";
const INDEX: &str = "idx_delivery_conversation";
const THIS: &str = "0010-delivery-conversation-index";

/// A Brain Python makes, with only the migrations up to `through` when given (an older release's).
fn python_brain(name: &str, through: Option<&str>) -> PathBuf {
    let root = scratch_dir(name).join("brain");
    run_python(
        "import sys\nfrom mentis.spine import migrations as m\nupto = sys.argv[2]\n\
         if upto:\n    ids = [x.id for x in m.MIGRATIONS]\n    m.MIGRATIONS = m.MIGRATIONS[:ids.index(upto) + 1]\n\
         from mentis.api import create_corpus\nc = create_corpus(sys.argv[1])\n\
         getattr(c, 'close', lambda: None)()",
        &[root.to_str().unwrap(), through.unwrap_or("")],
    );
    root
}

fn plan(reader: &dyn RecordReader) -> Vec<String> {
    let mut scope = reader.read_scope(ReadClass::Agent).unwrap();
    let mut lines = Vec::new();
    scope
        .query(
            "EXPLAIN QUERY PLAN SELECT id FROM delivery WHERE conversation = ?1",
            &[Param::Null],
            &mut |row| {
                lines.push(row.value(3)?.text().unwrap_or("").to_owned());
                Ok(Flow::Continue)
            },
        )
        .unwrap();
    lines
}

fn assert_searched(root: &Path, what: &str) {
    let reader = Brain::open(root).unwrap();
    let lines = plan(&reader);
    assert!(
        lines.iter().any(|l| l.starts_with("SEARCH delivery") && l.contains(INDEX)),
        "{what}: {lines:?}"
    );
    assert!(!lines.iter().any(|l| l.starts_with("SCAN delivery")), "{what}: {lines:?}");
}

fn has_index(root: &Path) -> bool {
    let db = Connection::open(format!("file:{}?mode=ro", root.join("corpus.db").display())).unwrap();
    db.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = ?1",
        [INDEX],
        |r| r.get::<_, i64>(0),
    )
    .unwrap()
        == 1
}

fn ledger_ids(root: &Path) -> Vec<String> {
    let db = Connection::open(format!("file:{}?mode=ro", root.join("corpus.db").display())).unwrap();
    let mut st = db.prepare("SELECT id FROM schema_migration ORDER BY seq").unwrap();
    st.query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap()
}

/// Python's own check of a Brain: ledger, evidence, chain, triggers and every declared index.
fn python_verifies(root: &Path, version: i64) {
    let out = run_python(
        "import sys\nfrom mentis.spine.migrations import verify\nr = verify(sys.argv[1])\n\
         ok = r['ok'] and r['status']['version'] == int(sys.argv[2]) and r['chain']['intact'] \
         and not r['missing_indexes']\nprint('OK' if ok else r['explain'])",
        &[root.to_str().unwrap(), &version.to_string()],
    );
    assert_eq!(out.trim(), "OK", "Python's verify refused the Brain");
}

#[test]
fn a_new_brain_finds_a_conversations_deliveries_by_the_index() {
    let made_by_python = python_brain("delivery-index-python", None);
    assert_searched(&made_by_python, "a Brain Python creates");
    python_verifies(&made_by_python, 10);

    let made_by_rust = scratch_dir("delivery-index-rust").join("brain");
    Brain::create(&made_by_rust).unwrap();
    assert_searched(&made_by_rust, "a Brain Rust creates");
    python_verifies(&made_by_rust, 10);
}

#[test]
fn rust_migrates_a_0009_brain_and_again_is_nothing() {
    let root = python_brain("delivery-index-0009", Some("0009-find-grams-split"));
    assert!(!has_index(&root));
    let done = migrate(&root).unwrap();
    assert_eq!(done.applied, [THIS]);
    assert_eq!((done.from_version, done.to_version), (9, 10));
    assert!(has_index(&root));
    assert_eq!(ledger_ids(&root).last().map(String::as_str), Some(THIS));
    assert_searched(&root, "a Brain Rust migrated");
    python_verifies(&root, 10);

    let again = migrate(&root).unwrap();
    assert!(again.applied.is_empty());
    assert_eq!((again.from_version, again.to_version), (10, 10));
    assert!(has_index(&root));
}

#[test]
fn an_interrupted_or_pre_made_index_is_resumed_safely() {
    // Interrupted: the step's work never committed (the whole migration is one transaction), so the
    // Brain is exactly at 0009 and the next run applies the step.
    let root = python_brain("delivery-index-interrupted", Some("0009-find-grams-split"));
    {
        let db = Connection::open(root.join("corpus.db")).unwrap();
        db.execute_batch(&format!(
            "BEGIN IMMEDIATE; CREATE INDEX IF NOT EXISTS {INDEX} ON delivery(conversation);"
        ))
        .unwrap();
        drop(db); // closed without COMMIT
    }
    assert!(!has_index(&root));
    assert_eq!(migrate(&root).unwrap().applied, [THIS]);
    assert!(has_index(&root));
    python_verifies(&root, 10);

    // Pre-made: the index exists (say, re-created by `rebuild_derived`) but the ledger is at 0009;
    // IF NOT EXISTS keeps it and the step is recorded once.
    let root = python_brain("delivery-index-premade", Some("0009-find-grams-split"));
    Connection::open(root.join("corpus.db"))
        .unwrap()
        .execute_batch(&format!("CREATE INDEX {INDEX} ON delivery(conversation);"))
        .unwrap();
    assert_eq!(migrate(&root).unwrap().applied, [THIS]);
    assert_eq!(ledger_ids(&root).iter().filter(|id| *id == THIS).count(), 1);
    python_verifies(&root, 10);
}

#[test]
fn a_release_that_knows_only_0009_still_opens_and_writes_it() {
    let root = python_brain("delivery-index-older-reader", None);
    // Python of a release whose list ends at 0009: the gate reads the later additive step as
    // usable (`version > target and min_reader <= target`), and it writes.
    let out = run_python(
        "import sys\nfrom mentis.spine import migrations as m\n\
         ids = [x.id for x in m.MIGRATIONS]\n\
         m.MIGRATIONS = m.MIGRATIONS[:ids.index('0009-find-grams-split') + 1]\n\
         st = m.status_of(sys.argv[1])\nassert st.state == m.OPEN, (st.state, st.problems)\n\
         assert st.version == 10 and st.min_reader == 2, (st.version, st.min_reader)\n\
         import mentis.api as api\nc = api.open_corpus(sys.argv[1])\n\
         api.brain(c).conversations.resolve_participant('@o', about='the owner')\nc.close()\n\
         print('OK')",
        &[root.to_str().unwrap()],
    );
    assert_eq!(out.trim(), "OK");
    python_verifies(&root, 10);
}

/// `brain verify` (Python-free) declares the index as Python's does: gone, the Brain is not sound
/// and the index is named.
#[test]
fn brain_verify_names_the_index_when_it_is_gone() {
    let root = scratch_dir("delivery-index-verify").join("brain");
    Brain::create(&root).unwrap();
    assert!(brain_verify(&root).unwrap().1);
    Connection::open(root.join("corpus.db"))
        .unwrap()
        .execute_batch(&format!("DROP INDEX {INDEX};"))
        .unwrap();
    let (answer, sound) = brain_verify(&root).unwrap();
    assert!(!sound);
    let theirs = run_python(
        "import sys\nfrom mentis.spine.migrations import verify\nr = verify(sys.argv[1])\n\
         print(r['ok'], ','.join(r['missing_indexes']))",
        &[root.to_str().unwrap()],
    );
    assert_eq!(theirs.trim(), format!("False {INDEX}"));
    assert_eq!(
        answer.get("missing_indexes").map(|lacking| lacking.dumps()),
        Some(format!("[\"{INDEX}\"]"))
    );
}

/// TEST's Brain (2026-12-03) holds 5,297 deliveries in 96 Conversations beside 72,747 entries and
/// 119,640 acts; this Brain holds ten times its deliveries and acts. The migration's cost is the
/// index build plus the framework's in-transaction checks (integrity_check over the whole file).
#[test]
fn a_production_shaped_brain_migrates_in_bounded_time() {
    let root = python_brain("delivery-index-production", Some("0009-find-grams-split"));
    let (deliveries, acts, conversations) = (52_970_i64, 1_196_400_i64, 960_i64);
    {
        let mut db = Connection::open(root.join("corpus.db")).unwrap();
        let tx = db.transaction().unwrap();
        {
            let mut add = tx
                .prepare(
                    "INSERT INTO delivery (id, execution, conversation, participant, runtime, \
                     mechanism, at, material, behavioural_sources, operation_ok) \
                     VALUES (?1, ?2, ?3, ?4, 'claude', 'mcp', ?5, ?6, '[]', 1)",
                )
                .unwrap();
            for n in 0..deliveries {
                // about one in twenty recorded outside any Conversation, as runs' own deliveries are
                let conversation = (n % 20 != 0).then(|| format!("ent-c{:011}", n % conversations));
                add.execute(params![
                    format!("dlv-{n:012x}"),
                    format!("exe-{:012x}", n / 7),
                    conversation,
                    format!("ent-p{:011}", n % 13),
                    1_700_000_000.0 + n as f64,
                    format!("{{\"text\":\"delivered material {n}\"}}"),
                ])
                .unwrap();
            }
            let mut act = tx
                .prepare(
                    "INSERT INTO operational (id, at, actor, act, conversation, about, detail) \
                     VALUES (?1, ?2, 'mentis', 'run-progress', ?3, '[]', '{}')",
                )
                .unwrap();
            for n in 0..acts {
                act.execute(params![
                    format!("opr-x{n:011x}"),
                    1_700_000_000.0 + n as f64,
                    format!("ent-c{:011}", n % conversations),
                ])
                .unwrap();
            }
        }
        tx.commit().unwrap();
    }
    let started = Instant::now();
    let done = migrate(&root).unwrap();
    let took = started.elapsed();
    eprintln!(
        "0010 on {deliveries} deliveries / {acts} acts: {:.2} s",
        took.as_secs_f64()
    );
    assert_eq!(done.applied, [THIS]);
    assert_searched(&root, "a production-shaped Brain");
    // One Conversation's deliveries are read by the index: its rows, not the table's.
    let reader = Brain::open(&root).unwrap();
    let mut scope = reader.read_scope(ReadClass::Agent).unwrap();
    let mut found = 0;
    scope
        .query(DELIVERIES, &[Param::Text("ent-c00000000001")], &mut |_| {
            found += 1;
            Ok(Flow::Continue)
        })
        .unwrap();
    let expected = (0..deliveries).filter(|n| n % 20 != 0 && n % conversations == 1).count();
    assert_eq!(found, expected, "the Conversation's deliveries");
    // Generous: the step must stay a short maintenance pause, not a rebuild (measured is printed).
    assert!(took.as_secs() < 120, "0010 took {took:?}");
}

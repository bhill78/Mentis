//! The writer task's own behaviour (M2, `docs/rust/contracts/writer.md`): one transaction per job,
//! the bounded queue, the writer lock, refusals, and a panicking job. Byte parity with Python's
//! `Store` is `tests/test_m2_writer_parity.py`'s, over the same driver.

mod support;

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use mentis_record::pyjson::Py;
use mentis_record::write::{ActRecord, EntryRecord, WriteError, Writer, WriterConfig, WriterRefused};
use mentis_record::{BrainOpener, Flow, OpenRefused, Param, Value, canonical, row_hash};
use rusqlite::Connection;
use support::{run_python, scratch_dir};

/// A new Brain, made by Python's own `create_corpus`: the real schema, triggers and index.
fn new_brain(name: &str) -> PathBuf {
    let root = scratch_dir(name).join("brain");
    run_python(
        "import sys\nfrom mentis.api import create_corpus\nc = create_corpus(sys.argv[1])\n\
         getattr(c, 'close', lambda: None)()",
        &[root.to_str().unwrap()],
    );
    root
}

fn act(id: &str, name: &str) -> ActRecord {
    ActRecord {
        id: id.into(),
        at: 1795000000.5,
        actor: "owner".into(),
        act: name.into(),
        about: Some(Py::List(vec![Py::str("ent-0123456789ab")])),
        detail: Some(Py::Dict(vec![("n".into(), Py::Float(0.1))])),
        ..ActRecord::default()
    }
}

fn count(root: &Path, sql: &str) -> i64 {
    let db = Connection::open(root.join("corpus.db")).unwrap();
    db.query_row(sql, [], |r| r.get(0)).unwrap()
}

fn config(queue: usize, lock_wait: Duration) -> WriterConfig {
    WriterConfig {
        queue,
        lock_wait,
        ..WriterConfig::default()
    }
}

#[test]
fn an_act_is_chained_on_the_head_read_inside_its_transaction() {
    let root = new_brain("writer-chain");
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let first = writer.append_act(act("opr-000000000001", "probe")).unwrap();
    let second = writer.append_act(act("opr-000000000002", "probe")).unwrap();
    assert_eq!(second.prev_hash, first.hash);
    assert_eq!(second.seq, first.seq + 1);
    // the hash is the codec's over the row as stored
    let fields = [
        Value::Text(b"opr-000000000002"),
        Value::Real(1795000000.5),
        Value::Text(b"owner"),
        Value::Text(b"probe"),
        Value::Null,
        Value::Null,
        Value::Null,
        Value::Null,
        Value::Null,
        Value::Null,
        Value::Text(br#"["ent-0123456789ab"]"#),
        Value::Text(br#"{"n": 0.1}"#),
    ];
    let material = canonical("operational", &fields).unwrap();
    assert_eq!(second.hash, row_hash(first.hash.as_bytes(), &material));
    drop(writer);
    task.join();
}

#[test]
fn a_job_is_one_transaction_and_an_error_rolls_all_of_it_back() {
    let root = new_brain("writer-atomic");
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let before = count(&root, "SELECT COUNT(*) FROM operational");
    let got = writer.run(|tx| {
        tx.append_act(&act("opr-00000000000a", "probe"))?;
        tx.append_act(&act("opr-00000000000b", "probe"))?;
        Err::<(), _>(WriteError::Refused {
            detail: "changed my mind".into(),
        })
    });
    assert!(matches!(got, Err(WriteError::Refused { .. })));
    assert_eq!(count(&root, "SELECT COUNT(*) FROM operational"), before);
    // and a check made inside the job sees the job's own appends
    let seen = writer
        .run(|tx| {
            tx.append_act(&act("opr-00000000000c", "probe"))?;
            let mut n = 0;
            tx.query(
                "SELECT COUNT(*) FROM operational WHERE id = ?1",
                &[Param::Text("opr-00000000000c")],
                &mut |row| {
                    n = row.value(0)?.integer().unwrap();
                    Ok(Flow::Stop)
                },
            )?;
            Ok(n)
        })
        .unwrap();
    assert_eq!(seen, 1);
    drop(writer);
    task.join();
}

#[test]
fn committed_jobs_wake_record_waiters_and_rollbacks_do_not() {
    let root = new_brain("writer-commit-wake");
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let position = writer.commit_position();
    let waiting = writer.clone();
    let woke =
        thread::spawn(move || waiting.wait_for_commit_after(position, Duration::from_secs(5)));
    writer.append_act(act("opr-00000000000d", "probe")).unwrap();
    assert!(woke.join().unwrap().is_some());

    let position = writer.commit_position();
    assert!(
        writer
            .run(|_| Err::<(), _>(WriteError::Refused {
                detail: "no".into()
            }))
            .is_err()
    );
    assert_eq!(
        writer.wait_for_commit_after(position, Duration::from_millis(50)),
        None
    );
    drop(writer);
    task.join();
}

#[test]
fn a_read_through_the_transaction_cannot_write() {
    let root = new_brain("writer-query");
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let got = writer.run(|tx| tx.query("DELETE FROM ref_index", &[], &mut |_| Ok(Flow::Continue)));
    assert!(matches!(got, Err(WriteError::Refused { .. })), "{got:?}");
    drop(writer);
    task.join();
}

#[test]
fn a_full_queue_refuses_at_once() {
    let root = new_brain("writer-queue");
    let (writer, task) = Writer::open(&root, config(1, Duration::from_secs(5))).unwrap();
    let (started, wait_started) = mpsc::channel();
    let (release, held) = mpsc::channel::<()>();
    let busy = writer
        .submit(move |_| {
            started.send(()).unwrap();
            held.recv().unwrap();
            Ok(())
        })
        .unwrap();
    wait_started.recv().unwrap();
    let queued = writer.submit(|_| Ok(())).unwrap();
    assert_eq!(writer.submit(|_| Ok(())).err(), Some(WriteError::QueueFull));
    release.send(()).unwrap();
    busy.wait().unwrap();
    queued.wait().unwrap();
    drop(writer);
    task.join();
}

#[test]
fn the_writer_lock_is_waited_for_within_its_bound() {
    let root = new_brain("writer-lock");
    let (one, one_task) = Writer::open(&root, config(4, Duration::from_secs(5))).unwrap();
    let (two, two_task) = Writer::open(&root, config(4, Duration::from_millis(200))).unwrap();
    let (started, wait_started) = mpsc::channel();
    let (release, held) = mpsc::channel::<()>();
    let holding = one
        .submit(move |_| {
            started.send(()).unwrap();
            held.recv().unwrap();
            Ok(())
        })
        .unwrap();
    wait_started.recv().unwrap();
    assert_eq!(
        two.append_act(act("opr-0000000000d1", "probe")).err(),
        Some(WriteError::WriterLockBusy)
    );
    release.send(()).unwrap();
    holding.wait().unwrap();
    two.append_act(act("opr-0000000000d2", "probe")).unwrap();
    drop((one, two));
    one_task.join();
    two_task.join();
}

#[test]
fn a_panicking_job_is_rolled_back_and_the_writer_goes_on() {
    let root = new_brain("writer-panic");
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let before = count(&root, "SELECT COUNT(*) FROM operational");
    let got = writer.run(|tx| -> Result<(), WriteError> {
        tx.append_act(&act("opr-0000000000e1", "probe"))?;
        panic!("a job's own bug");
    });
    assert_eq!(got.err(), Some(WriteError::Panicked));
    assert_eq!(count(&root, "SELECT COUNT(*) FROM operational"), before);
    writer.append_act(act("opr-0000000000e2", "probe")).unwrap();
    assert_eq!(count(&root, "SELECT COUNT(*) FROM operational"), before + 1);
    drop(writer);
    task.join();
}

#[test]
fn what_python_could_not_read_back_is_refused_before_anything_is_written() {
    let root = new_brain("writer-deep");
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let mut deep = Py::List(Vec::new());
    for _ in 0..260 {
        deep = Py::List(vec![deep]);
    }
    let mut rec = act("opr-0000000000f1", "probe");
    rec.detail = Some(Py::Dict(vec![("deep".into(), deep)]));
    assert!(matches!(
        writer.append_act(rec),
        Err(WriteError::Unsure { .. })
    ));
    drop(writer);
    task.join();
}

/// RELEASE GATE (owner, 2026-11-30): the search index without its upkeep is never written.
#[test]
fn the_writer_refuses_the_search_index_without_its_upkeep_and_names_the_repair() {
    for held in ["4", "5"] {
        let root = scratch_dir(&format!("writer-index-{held}")).join("brain");
        run_python(
            "import sys\nfrom mentis.spine import migrations as M\n\
             M.create_brain(sys.argv[1], ms=M.MIGRATIONS[:int(sys.argv[2])])",
            &[root.to_str().unwrap(), held],
        );
        let refused = Writer::open(&root, WriterConfig::default()).err().unwrap();
        assert!(
            matches!(
                refused,
                WriterRefused::Open(OpenRefused::SearchIndexUnrepaired { .. })
            ),
            "{refused:?}"
        );
        let said = refused.to_string();
        for named in ["0006-entry-fts-upkeep", "--apply", "remediate-erasure"] {
            assert!(said.contains(named), "{said}");
        }
        // it is still read, and the repair opens it
        assert!(mentis_record::Brain::open(&root).is_ok());
        mentis_record::migrate(&root).unwrap();
        let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
        drop(writer);
        task.join();
    }
    // a Brain from before the index is written as before (a rollback's, production's)
    let root = scratch_dir("writer-index-3").join("brain");
    run_python(
        "import sys\nfrom mentis.spine import migrations as M\n\
         M.create_brain(sys.argv[1], ms=M.MIGRATIONS[:3])",
        &[root.to_str().unwrap()],
    );
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    drop(writer);
    task.join();
}

#[test]
fn the_writer_is_refused_where_a_reader_is() {
    let missing = scratch_dir("writer-missing");
    assert!(matches!(
        Writer::open(&missing, WriterConfig::default()).err(),
        Some(WriterRefused::Open(OpenRefused::Missing { .. }))
    ));
    let root = new_brain("writer-restoring");
    std::fs::write(root.join(".mentis.restoring"), b"{}").unwrap();
    assert!(matches!(
        Writer::open(&root, WriterConfig::default()).err(),
        Some(WriterRefused::Open(OpenRefused::Restoring { .. }))
    ));
    // a schema ledger this build doesn't name
    let other = new_brain("writer-ledger");
    let db = Connection::open(other.join("corpus.db")).unwrap();
    db.execute_batch("DROP TRIGGER IF EXISTS schema_migration_no_update; UPDATE schema_migration SET checksum = 'x' WHERE id = '0002-erasure';")
        .unwrap();
    drop(db);
    assert!(matches!(
        Writer::open(&other, WriterConfig::default()).err(),
        Some(WriterRefused::Open(OpenRefused::UnsupportedSchema { .. }))
    ));
}

/// A Turn's text is indexed by the Brain's own triggers, whichever writer appends it. Eight times
/// the text must not cost the square of that (under `0008-find-grams` alone, 1 MiB took 55 s and
/// 128 KiB took 1 s), and the grams kept are the ones live content says.
#[test]
fn a_long_turn_costs_about_its_length_to_write() {
    let root = new_brain("writer-long-turn");
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let mut spent = Vec::new();
    for (id, size) in [("ent-00000000c001", 1usize << 17), ("ent-00000000c002", 1 << 20)] {
        let text: String = "lorem ipsum dolor ".chars().cycle().take(size).collect();
        let record = EntryRecord {
            id: id.into(),
            family: "entry".into(),
            def_name: Some("contribution".into()),
            def_version: Some(1),
            body: Py::Dict(vec![(
                "parts".into(),
                Py::List(vec![Py::Dict(vec![
                    ("type".into(), Py::str("text")),
                    ("text".into(), Py::str(&text)),
                ])]),
            )]),
            attributed_to: "owner".into(),
            recorded_at: 1795000000.5,
            written_by: None,
            origin: None,
            link_from: None,
            link_to: None,
            link_relation: None,
            link_relation_version: None,
        };
        let began = std::time::Instant::now();
        writer
            .run(move |tx| {
                tx.append_entry(&record)?;
                Ok(())
            })
            .unwrap();
        spent.push(began.elapsed());
    }
    drop(writer);
    task.join();
    eprintln!("128 KiB {:?}, 1 MiB {:?}", spent[0], spent[1]);
    assert!(
        spent[1] < spent[0].max(Duration::from_millis(100)) * 24,
        "{spent:?}"
    );
    run_python(
        "import sqlite3, sys, os\nfrom mentis.spine import remediation as R\n\
         db = sqlite3.connect(os.path.join(sys.argv[1], 'corpus.db'))\n\
         assert db.execute('SELECT COUNT(*) FROM entry_gram').fetchone()[0] > 100\n\
         assert not any(R.gram_findings(db).values())",
        &[root.to_str().unwrap()],
    );
}

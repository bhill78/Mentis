//! The writer under stress, before any route uses it (owner, 2026-11-28): concurrent submitters
//! in threads and processes, a full queue, Python's `Store` writing the same copy, cancellation,
//! failed writes, and a writer process killed mid-transaction. Each test works on its own Brain
//! copy (`stress_support::copy`) and checks the record afterwards: every acknowledged group whole,
//! none torn, no fork, no two transactions at once, both chain verifiers.
//!
//! The child processes are this binary again, running the `child` test with `M2_STRESS_CHILD` set.

mod stress;

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Barrier, mpsc};
use std::time::{Duration, Instant};

use mentis_record::write::{
    ActRecord, CheckpointBounds, CheckpointPolicy, WriteError, Writer, WriterConfig,
};
use mentis_record::{Brain, BrainOpener, Flow, ReadClass, RecordReader};
use stress::*;

const CHILD: &str = "M2_STRESS_CHILD";

/// This binary again, as a writer process: `mode root tag threads jobs`.
fn spawn_child(mode: &str, root: &Path, tag: u32, threads: u32, jobs: u32) -> Child {
    std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child", "--nocapture", "--test-threads", "1"])
        .env(
            CHILD,
            format!("{mode}|{}|{tag}|{threads}|{jobs}", root.display()),
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap()
}

/// A child's line, from its first `ack` or `holding`: libtest prints `test child ... ` with no
/// newline, so the first line a child prints follows it.
fn words_of(line: &str) -> Vec<&str> {
    let at = ["ack ", "holding ", "submit "]
        .iter()
        .filter_map(|w| line.find(w))
        .min()
        .unwrap_or(0);
    line[at..].split_whitespace().collect()
}

/// What a child said: `ack <tag> <k>` per commit, plus anything else it printed.
fn acks_of(child: &mut Child) -> (Vec<(u32, u32)>, Vec<String>) {
    let out = child.stdout.take().unwrap();
    let mut acks = Vec::new();
    let mut other = Vec::new();
    for line in BufReader::new(out).lines().map_while(Result::ok) {
        let words = words_of(&line);
        match words.as_slice() {
            ["ack", tag, k] => acks.push((tag.parse().unwrap(), k.parse().unwrap())),
            _ => other.push(line),
        }
    }
    (acks, other)
}

#[test]
fn child() {
    let Ok(spec) = std::env::var(CHILD) else {
        return;
    };
    let parts: Vec<&str> = spec.split('|').collect();
    let (mode, root) = (parts[0], Path::new(parts[1]));
    let tag: u32 = parts[2].parse().unwrap();
    let threads: u32 = parts[3].parse().unwrap();
    let jobs: u32 = parts[4].parse().unwrap();
    let (writer, task) = Writer::open(root, WriterConfig::default()).unwrap();
    if mode == "burst" {
        // writes `jobs` 30-row groups as fast as it can, says so, then idles until killed: the
        // writer's quiet checkpoint of a large log starts 100 ms after the last commit
        for k in 0..jobs {
            writer.run(move |tx| write_group(tx, tag, k, 27)).unwrap();
            println!("ack {tag} {k}");
        }
        println!("burst {tag}");
        std::thread::sleep(Duration::from_secs(600));
    }
    let hold_at = if mode == "hold" { Some(jobs / 2) } else { None };
    let handles: Vec<_> = (0..threads)
        .map(|t| {
            let writer = writer.clone();
            std::thread::spawn(move || {
                for k in (t..jobs).step_by(threads as usize) {
                    let holding = hold_at == Some(k);
                    println!("submit {tag} {k}");
                    let got = writer.run(move |tx| {
                        let done = write_group(tx, tag, k, 0)?;
                        if holding {
                            println!("holding {tag} {k}");
                            std::thread::sleep(Duration::from_secs(60));
                        }
                        Ok(done)
                    });
                    if said(got) {
                        println!("ack {tag} {k}");
                    }
                }
            })
        })
        .collect();
    for h in handles {
        let _ = h.join();
    }
    drop(writer);
    task.join();
}

/// Whether a write committed; a failure is said, with its words.
fn said<T>(got: Result<T, WriteError>) -> bool {
    match got {
        Ok(_) => true,
        Err(error) => {
            eprintln!("write failed: {error:?}");
            false
        }
    }
}

fn reader_loop(root: &Path, stop: Arc<AtomicBool>) -> std::thread::JoinHandle<(u64, u64)> {
    let reader = Brain::open(root).unwrap();
    let held = baseline().1;
    std::thread::spawn(move || {
        let (mut snapshots, mut torn) = (0u64, 0u64);
        while !stop.load(Ordering::Relaxed) {
            let Ok(mut scope) = reader.read_scope(ReadClass::Foreground) else {
                continue;
            };
            let mut counts = [0i64; 3];
            let got = scope.query(
                "SELECT (SELECT COUNT(*) FROM entry WHERE id GLOB 'ent-ffff*'), \
                 (SELECT COUNT(*) FROM operational WHERE id GLOB 'opr-ffff*'), \
                 (SELECT COUNT(*) FROM delivery WHERE id GLOB 'dlv-ffff*')",
                &[],
                &mut |row| {
                    for (i, c) in counts.iter_mut().enumerate() {
                        *c = row.value(i)?.integer().unwrap_or(-1) - held[i];
                    }
                    Ok(Flow::Stop)
                },
            );
            if got.is_ok() {
                snapshots += 1;
                if counts[0] != counts[1] || counts[1] != counts[2] {
                    torn += 1;
                }
            }
        }
        (snapshots, torn)
    })
}

fn assert_record(root: &Path, acked: &[(u32, u32)]) -> Audit {
    let audit = audit(root);
    assert!(audit.torn.is_empty(), "torn groups: {:?}", audit.torn);
    assert_eq!(audit.forks, 0, "a chain forked");
    assert_eq!(audit.overlaps, 0, "two transactions were open at once");
    for (tag, k) in acked {
        assert!(
            audit.whole.get(tag).is_some_and(|s| s.contains(k)),
            "acknowledged group {tag}/{k} is not in the record"
        );
    }
    let (rust, python, said) = verify_both(root);
    assert!(rust, "Rust's verifier refused the copy");
    assert!(python, "Python's verifier refused the copy: {said}");
    assert!(integrity_ok(root));
    audit
}

/// (1) Many submitters: threads in this process and three other writer processes, readers beside.
#[test]
fn many_submitters_in_threads_and_processes_make_one_chain() {
    let copy = copy("stress-many");
    let stop = Arc::new(AtomicBool::new(false));
    let readers: Vec<_> = (0..3)
        .map(|_| reader_loop(&copy.root, Arc::clone(&stop)))
        .collect();
    let mut children: Vec<Child> = (1..=3)
        .map(|p| spawn_child("run", &copy.root, p, 8, 300))
        .collect();
    let (writer, task) = Writer::open(&copy.root, WriterConfig::default()).unwrap();
    let acked: Vec<(u32, u32)> = std::thread::scope(|s| {
        let hs: Vec<_> = (0..16u32)
            .map(|t| {
                let writer = writer.clone();
                s.spawn(move || {
                    (0..60u32)
                        .filter(|&k| said(writer.run(move |tx| write_group(tx, 0x40 + t, k, 0))))
                        .map(|k| (0x40 + t, k))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        hs.into_iter().flat_map(|h| h.join().unwrap()).collect()
    });
    let mut all = acked.clone();
    for child in &mut children {
        let (acks, _) = acks_of(child);
        assert!(child.wait().unwrap().success());
        all.extend(acks);
    }
    stop.store(true, Ordering::Relaxed);
    let seen: Vec<(u64, u64)> = readers.into_iter().map(|h| h.join().unwrap()).collect();
    drop(writer);
    task.join();
    assert_eq!(
        all.len(),
        16 * 60 + 3 * 300,
        "every submitted group was acknowledged"
    );
    let audit = assert_record(&copy.root, &all);
    assert_eq!(audit.intervals as usize, all.len());
    for (snapshots, torn) in seen {
        assert!(snapshots > 0);
        assert_eq!(torn, 0, "a reader saw a torn group");
    }
}

/// (1) A full queue refuses at once, and what it accepted all commits.
#[test]
fn a_full_queue_refuses_at_once_and_loses_nothing_it_took() {
    let copy = copy("stress-full");
    let (writer, task) = Writer::open(
        &copy.root,
        WriterConfig {
            queue: 8,
            ..Default::default()
        },
    )
    .unwrap();
    let (held, hold) = mpsc::channel::<()>();
    let (started, wait_started) = mpsc::channel();
    let blocker = writer
        .submit(move |_| {
            started.send(()).unwrap();
            hold.recv().unwrap();
            Ok(())
        })
        .unwrap();
    wait_started.recv().unwrap();
    let refusals = Arc::new(AtomicU64::new(0));
    let slowest_refusal = Arc::new(AtomicU64::new(0));
    let barrier = Arc::new(Barrier::new(16));
    let accepted: Vec<_> = std::thread::scope(|s| {
        let hs: Vec<_> = (0..16u32)
            .map(|t| {
                let (writer, refusals, slowest, barrier) = (
                    writer.clone(),
                    Arc::clone(&refusals),
                    Arc::clone(&slowest_refusal),
                    Arc::clone(&barrier),
                );
                s.spawn(move || {
                    barrier.wait();
                    let mut mine = Vec::new();
                    for k in 0..50u32 {
                        let asked = Instant::now();
                        match writer.submit(move |tx| write_group(tx, 0x10 + t, k, 0)) {
                            Ok(p) => mine.push(((0x10 + t, k), p)),
                            Err(WriteError::QueueFull) => {
                                refusals.fetch_add(1, Ordering::Relaxed);
                                slowest.fetch_max(
                                    asked.elapsed().as_micros() as u64,
                                    Ordering::Relaxed,
                                );
                            }
                            Err(other) => panic!("{other}"),
                        }
                    }
                    mine
                })
            })
            .collect();
        hs.into_iter().flat_map(|h| h.join().unwrap()).collect()
    });
    assert_eq!(accepted.len(), 8, "exactly the queue's room was taken");
    assert_eq!(refusals.load(Ordering::Relaxed), 16 * 50 - 8);
    assert_eq!(writer.stats().queued(), 8);
    assert!(
        slowest_refusal.load(Ordering::Relaxed) < 50_000,
        "a refusal took {} µs",
        slowest_refusal.load(Ordering::Relaxed)
    );
    held.send(()).unwrap();
    blocker.wait().unwrap();
    let acked: Vec<_> = accepted
        .into_iter()
        .map(|(g, p)| {
            p.wait().unwrap();
            g
        })
        .collect();
    drop(writer);
    task.join();
    assert_record(&copy.root, &acked);
}

const PYTHON_WRITER: &str = r#"
import json, sys, time
from mentis.spine.store import Store
root, tag, jobs = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
s = Store(root, access="write")
busy = 0
def gid(p, k): return f"{p}-ffff{tag:02x}{k:06x}"
for k in range(jobs):
    try:
        with s.write():
            t0 = time.time_ns()
            e = gid("ent", k)
            s.append_entry({"id": e, "family": "entry",
                            "definition": {"name": "contribution", "version": 1},
                            "body": {"parts": [{"type": "text", "text": f"py {k}"}]},
                            "attributed_to": "owner", "written_by": "m2-stress-py",
                            "recorded_at": t0 / 1e9})
            s.append_delivery({"id": gid("dlv", k), "execution": f"exe-{(tag << 24 | k):012x}",
                               "mechanism": "mcp", "at": t0 / 1e9, "material": {"turn": e},
                               "operation_ok": True})
            s.append_operational({"id": gid("opr", k), "at": t0 / 1e9, "actor": "owner",
                                  "act": "turn-said", "turn": e, "about": [e],
                                  "detail": {"t0": t0, "t1": time.time_ns(), "by": "python"}})
        print(f"ack {tag} {k}", flush=True)
    except Exception as exc:
        busy += 1
        print(f"error {type(exc).__name__}: {exc}", flush=True)
s.close()
print(f"busy {busy}", flush=True)
"#;

/// (2) Python's `Store` writing the same copy while the Rust writer does: never two writers at
/// once, nothing lost, one chain.
#[test]
fn python_store_and_the_rust_writer_on_one_copy_never_fork() {
    let copy = copy("stress-python");
    // Python's Store writes only a Brain at its own schema: the copy is brought to it first
    // (`0003-operational-act-index`, additive; the Rust writer reads either).
    let migrated = python()
        .args(["-m", "mentis.migrate"])
        .arg(&copy.root)
        .arg("--apply")
        .output()
        .unwrap();
    assert!(migrated.status.success(), "{}", String::from_utf8_lossy(&migrated.stderr));
    let mut pythons: Vec<Child> = (0..2u32)
        .map(|p| {
            python()
                .arg("-c")
                .arg(PYTHON_WRITER)
                .arg(&copy.root)
                .arg((0xa0 + p).to_string())
                .arg("400")
                .stdout(Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    let mut rust_procs: Vec<Child> = (0..2)
        .map(|p| spawn_child("run", &copy.root, 0x60 + p, 4, 300))
        .collect();
    let (writer, task) = Writer::open(&copy.root, WriterConfig::default()).unwrap();
    let mut acked: Vec<(u32, u32)> = std::thread::scope(|s| {
        let hs: Vec<_> = (0..8u32)
            .map(|t| {
                let writer = writer.clone();
                s.spawn(move || {
                    (0..80u32)
                        .filter(|&k| said(writer.run(move |tx| write_group(tx, 0x70 + t, k, 0))))
                        .map(|k| (0x70 + t, k))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        hs.into_iter().flat_map(|h| h.join().unwrap()).collect()
    });
    let rust_here = acked.len();
    let mut python_errors = Vec::new();
    for child in pythons.iter_mut().chain(rust_procs.iter_mut()) {
        let (acks, other) = acks_of(child);
        assert!(child.wait().unwrap().success());
        acked.extend(acks);
        python_errors.extend(other.into_iter().filter(|l| l.starts_with("error")));
    }
    drop(writer);
    task.join();
    eprintln!(
        "python beside rust: {} groups acknowledged ({} by this process), python errors: {:?}",
        acked.len(),
        rust_here,
        python_errors.iter().take(3).collect::<Vec<_>>()
    );
    assert_eq!(rust_here, 8 * 80, "the Rust writer here lost none");
    let audit = assert_record(&copy.root, &acked);
    assert_eq!(
        audit.intervals as usize,
        acked.len(),
        "every committed group is acknowledged"
    );
}

/// (3) Cancellation: given up in the queue, given up mid-transaction, and at the commit's edge.
#[test]
fn a_job_given_up_before_its_commit_writes_nothing() {
    let copy = copy("stress-cancel");
    let (writer, task) = Writer::open(&copy.root, WriterConfig::default()).unwrap();
    let before = fingerprint(&copy.root);
    // in the queue: dropped, and timed out
    let (held, hold) = mpsc::channel::<()>();
    let (started, wait_started) = mpsc::channel();
    let blocker = writer
        .submit(move |_| {
            started.send(()).unwrap();
            hold.recv().unwrap();
            Ok(())
        })
        .unwrap();
    wait_started.recv().unwrap();
    for k in 0..5u32 {
        drop(
            writer
                .submit(move |tx| write_group(tx, 0x20, k, 0))
                .unwrap(),
        );
    }
    for k in 5..10u32 {
        let p = writer
            .submit(move |tx| write_group(tx, 0x20, k, 0))
            .unwrap();
        assert_eq!(
            p.wait_for(Duration::from_millis(5)).err(),
            Some(WriteError::Cancelled)
        );
    }
    held.send(()).unwrap();
    blocker.wait().unwrap();
    // mid-transaction: the job is inside BEGIN IMMEDIATE, with rows appended, when given up. It
    // stays there until the give-up has been answered, so the wait cannot outlast it.
    let (inside, wait_inside) = mpsc::channel();
    let (go, wait_go) = mpsc::channel::<()>();
    let p = writer
        .submit(move |tx| {
            let done = write_group(tx, 0x21, 0, 0)?;
            inside.send(()).unwrap();
            wait_go.recv().unwrap();
            Ok(done)
        })
        .unwrap();
    wait_inside.recv().unwrap();
    assert_eq!(
        p.wait_for(Duration::from_millis(10)).err(),
        Some(WriteError::Cancelled)
    );
    go.send(()).unwrap();
    // let it reach its commit and roll back
    writer.run(|_| Ok(())).unwrap();
    assert_eq!(
        fingerprint(&copy.root),
        before,
        "nothing of a given-up job was written"
    );
    assert_eq!(writer.stats().cancelled, 11);
    // at the edge: whatever the answer says is what the record holds. Each job's body has written
    // its rows and then waits, so the test knows the job is at THE ONE DECISION (txn.rs) and
    // not before or after it. From there, in turn:
    //  - the wait ends before the decision (the body still held): given up, nothing written;
    //  - the wait ends after it (the commit observed through `wait_for_commit_after`, which
    //    moves before the answer is sent): committed, through `wait_for`'s "already reached its
    //    commit" path or its answer;
    //  - the wait ends as the body is let go: a true race, either answer, matched to the record.
    let mut said = Vec::new();
    for k in 0..300u32 {
        let (at, wait_at) = mpsc::channel::<()>();
        let (go, wait_go) = mpsc::channel::<()>();
        let p = writer
            .submit(move |tx| {
                let done = write_group(tx, 0x22, k, 0)?;
                at.send(()).unwrap();
                wait_go.recv().unwrap();
                Ok(done)
            })
            .unwrap();
        wait_at.recv().unwrap();
        let answer = match k % 3 {
            0 => {
                let answer = p.wait_for(Duration::ZERO);
                go.send(()).unwrap();
                assert_eq!(
                    answer.as_ref().err(),
                    Some(&WriteError::Cancelled),
                    "{k}: given up before its decision and not cancelled"
                );
                answer
            }
            1 => {
                let position = writer.commit_position();
                go.send(()).unwrap();
                assert!(
                    writer
                        .wait_for_commit_after(position, Duration::from_secs(60))
                        .is_some(),
                    "{k}: let go and never committed"
                );
                let answer = p.wait_for(Duration::ZERO);
                assert!(answer.is_ok(), "{k}: decided to commit and answered {answer:?}");
                answer
            }
            _ => {
                go.send(()).unwrap();
                p.wait_for(Duration::ZERO)
            }
        };
        said.push((k, answer));
    }
    writer.run(|_| Ok(())).unwrap();
    drop(writer);
    task.join();
    let audit = audit(&copy.root);
    let held = audit.whole.get(&0x22).cloned().unwrap_or_default();
    let (mut committed, mut cancelled) = (0, 0);
    for (k, answer) in said {
        match answer {
            Ok(_) => {
                committed += 1;
                assert!(held.contains(&k), "{k} answered committed and isn't there");
            }
            Err(WriteError::Cancelled) => {
                cancelled += 1;
                assert!(!held.contains(&k), "{k} answered cancelled and is there");
            }
            Err(other) => panic!("{other}"),
        }
    }
    eprintln!("at the edge: {committed} committed, {cancelled} cancelled");
    assert!(
        committed > 0 && cancelled > 0,
        "the edge was not reached both ways"
    );
    assert_record(&copy.root, &[]);
}

/// (4) Failed writes: injected errors and panics, constraint failures, a deletion-ledger refusal.
#[test]
fn a_failed_write_leaves_no_row_and_the_chain_intact() {
    let copy = copy("stress-fail");
    let (writer, task) = Writer::open(&copy.root, WriterConfig::default()).unwrap();
    let before = fingerprint(&copy.root);
    let some_entry: String = rusqlite::Connection::open(copy.root.join("corpus.db"))
        .unwrap()
        .query_row("SELECT id FROM entry ORDER BY seq LIMIT 1", [], |r| {
            r.get(0)
        })
        .unwrap();
    let failures: Vec<(&str, WriteError)> = vec![
        (
            "an error after appends",
            writer
                .run(|tx| {
                    write_group(tx, 0x30, 0, 5)?;
                    Err::<(), _>(WriteError::Refused {
                        detail: "injected".into(),
                    })
                })
                .unwrap_err(),
        ),
        (
            "a panic after appends",
            writer
                .run(|tx| -> Result<(), WriteError> {
                    write_group(tx, 0x30, 1, 5)?;
                    panic!("injected");
                })
                .unwrap_err(),
        ),
        (
            "a duplicate id on the last row",
            writer
                .run(move |tx| {
                    write_group(tx, 0x30, 2, 3)?;
                    tx.append_act(&ActRecord {
                        id: gid("opr", 0x30, 2),
                        at: 1.0,
                        actor: "owner".into(),
                        act: "probe".into(),
                        ..ActRecord::default()
                    })
                })
                .unwrap_err(),
        ),
        (
            "an existing entry's id",
            writer
                .run(move |tx| {
                    write_group(tx, 0x30, 3, 0)?;
                    let mut dup = write_entry_like(&some_entry);
                    dup.recorded_at = 2.0;
                    tx.append_entry(&dup)
                })
                .unwrap_err(),
        ),
        (
            "an id holding '/'",
            writer
                .run(|tx| {
                    write_group(tx, 0x30, 4, 0)?;
                    tx.append_act(&ActRecord {
                        id: "opr-with/slash".into(),
                        at: 1.0,
                        actor: "owner".into(),
                        act: "probe".into(),
                        ..ActRecord::default()
                    })
                })
                .unwrap_err(),
        ),
    ];
    for (what, error) in &failures {
        eprintln!("{what}: {error}");
        assert_eq!(fingerprint(&copy.root), before, "{what} left rows behind");
    }
    assert!(matches!(failures[1].1, WriteError::Panicked));
    assert!(matches!(failures[2].1, WriteError::Sqlite { .. }));
    // the deletion ledger beside the copy now lists a deletion the copy doesn't hold
    let ledger = mentis_record::ledger_path(&copy.root);
    std::fs::write(
        &ledger,
        format!(
            "{{\"corpus_id\": \"{}\", \"conversation\": \"ent-000000000000\", \"deletion\": \
             \"opr-00000000dead\", \"digest\": \"00\", \"rows\": 1}}\n",
            writer.corpus_id()
        ),
    )
    .unwrap();
    std::thread::sleep(mentis_record::LEDGER_WATCH * 2);
    let refused = writer.run(|tx| write_group(tx, 0x30, 5, 0)).unwrap_err();
    assert!(
        matches!(refused, WriteError::DeletionsNotHeld { .. }),
        "{refused}"
    );
    assert_eq!(fingerprint(&copy.root), before);
    std::fs::remove_file(&ledger).unwrap();
    std::thread::sleep(mentis_record::LEDGER_WATCH * 2);
    writer.run(|tx| write_group(tx, 0x30, 6, 0)).unwrap();
    drop(writer);
    task.join();
    let audit = assert_record(&copy.root, &[(0x30, 6)]);
    assert_eq!(audit.whole.get(&0x30).map(|s| s.len()), Some(1));
}

fn write_entry_like(id: &str) -> mentis_record::write::EntryRecord {
    mentis_record::write::EntryRecord {
        id: id.to_owned(),
        family: "entry".into(),
        def_name: None,
        def_version: None,
        body: mentis_record::pyjson::Py::Dict(Vec::new()),
        attributed_to: "owner".into(),
        written_by: None,
        recorded_at: 1.0,
        origin: None,
        link_from: None,
        link_to: None,
        link_relation: None,
        link_relation_version: None,
    }
}

/// (5) Recovery: the writer process is killed while a job is inside its transaction, with others
/// queued behind it, five times over. Reopened at once, the record holds every acknowledged group
/// whole, nothing of the held job, nothing torn, and both verifiers accept it.
#[test]
fn a_writer_killed_mid_transaction_recovers_with_nothing_torn() {
    let copy = copy("stress-kill");
    let mut acked_all = Vec::new();
    for round in 0..5u32 {
        let tag = 0x50 + round;
        let mut child = spawn_child("hold", &copy.root, tag, 4, 400);
        let out = child.stdout.take().unwrap();
        let (lines, got_lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                let _ = lines.send(line);
            }
        });
        let mut acked = Vec::new();
        let mut submitted = std::collections::BTreeSet::new();
        let mut held = None;
        while held.is_none() {
            let line = got_lines
                .recv_timeout(Duration::from_secs(60))
                .expect("the child holds");
            let words = words_of(&line);
            match words.as_slice() {
                ["ack", t, k] => acked.push((t.parse::<u32>().unwrap(), k.parse::<u32>().unwrap())),
                ["holding", _, k] => held = Some(k.parse::<u32>().unwrap()),
                ["submit", _, k] => {
                    submitted.insert(k.parse::<u32>().unwrap());
                }
                _ => {}
            }
        }
        // the other threads are queued behind the held job now
        std::thread::sleep(Duration::from_millis(200));
        let wal = std::fs::metadata(copy.root.join("corpus.db-wal"))
            .map(|m| m.len())
            .unwrap_or(0);
        child.kill().unwrap();
        child.wait().unwrap();
        while let Ok(line) = got_lines.try_recv() {
            let words = words_of(&line);
            match words.as_slice() {
                ["ack", t, k] => acked.push((t.parse().unwrap(), k.parse().unwrap())),
                ["submit", _, k] => {
                    submitted.insert(k.parse::<u32>().unwrap());
                }
                _ => {}
            }
        }
        let reopened = Instant::now();
        let (writer, task) = Writer::open(&copy.root, WriterConfig::default()).expect("reopens");
        writer
            .run(move |tx| write_group(tx, 0x5f, round, 0))
            .expect("writes at once");
        let took = reopened.elapsed();
        drop(writer);
        task.join();
        let audit = assert_record(&copy.root, &acked);
        let whole = audit.whole.get(&tag).cloned().unwrap_or_default();
        let held = held.unwrap();
        assert!(
            !whole.contains(&held),
            "the held transaction's group survived the kill"
        );
        let unacked_but_held = whole.len() - acked.len();
        let acked_ks: std::collections::BTreeSet<u32> = acked.iter().map(|(_, k)| *k).collect();
        let not_done: Vec<u32> = submitted.difference(&acked_ks).copied().collect();
        let not_done_in_record = not_done.iter().filter(|k| whole.contains(k)).count();
        assert!(not_done.contains(&held));
        eprintln!(
            "round {round}: wal {wal} bytes at kill, {} acknowledged, {} submitted and not \
             acknowledged (the held one and those queued behind it: {not_done:?}), of which \
             {not_done_in_record} in the record; {} committed but not yet acknowledged; \
             reopened and wrote in {took:?}",
            acked.len(),
            not_done.len(),
            unacked_but_held
        );
        acked_all.extend(acked);
    }
    assert_record(&copy.root, &acked_all);
}

/// (Step 3) Checkpoints come from commits: after a burst they run once commits go quiet, the log
/// is all copied back, and an idle writer then runs none at all. Its close empties the log.
#[test]
fn checkpoints_follow_commits_and_an_idle_writer_runs_none() {
    let copy = copy("ckpt-quiet");
    let (writer, task) = Writer::open(&copy.root, WriterConfig::default()).unwrap();
    for k in 0..300u32 {
        writer.run(move |tx| write_group(tx, 0x71, k, 9)).unwrap();
    }
    let at_burst = writer.stats();
    assert!(at_burst.wal_frames > 0);
    // until the checkpoint thread has gone idle: no checkpoint for half a second
    let mut quiet = writer.stats();
    loop {
        std::thread::sleep(Duration::from_millis(500));
        let now = writer.stats();
        if now.checkpoints == quiet.checkpoints && now.checkpoints > at_burst.checkpoints {
            break;
        }
        quiet = now;
    }
    assert!(
        quiet.checkpoints > at_burst.checkpoints,
        "no checkpoint once commits went quiet"
    );
    // everything copied back: a reader's own PASSIVE finds nothing left to do
    {
        let c = rusqlite::Connection::open(copy.root.join("corpus.db")).unwrap();
        let (_, log, done): (i64, i64, i64) = c
            .query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .unwrap();
        assert_eq!(log, done, "frames were left in the log");
    }
    std::thread::sleep(Duration::from_secs(2));
    let idle = writer.stats();
    assert_eq!(
        idle.checkpoints, quiet.checkpoints,
        "an idle writer checkpointed"
    );
    assert_eq!(idle.checkpoint_micros_total, quiet.checkpoint_micros_total);
    drop(writer);
    task.join();
    assert_eq!(
        wal_bytes(&copy.root),
        0,
        "the writer's close did not empty the log"
    );
    assert_record(&copy.root, &[]);
}

/// (Step 3) A reader holding its snapshot keeps PASSIVE from copying past it, so the log grows,
/// and the checkpointer measures how long the reader held it back. Once the reader lets go,
/// PASSIVE catches up while writes go on, and the file is truncated. Writes and readers were
/// never stopped by any of it.
#[test]
fn a_long_reader_is_measured_and_its_log_is_taken_back() {
    let copy = copy("ckpt-reader");
    let bounds = CheckpointBounds {
        busy_frames: 256,
        hard_frames: 2048,
        ..CheckpointBounds::default()
    };
    let (writer, task) = Writer::open(
        &copy.root,
        WriterConfig {
            checkpoint_bounds: bounds,
            ..WriterConfig::default()
        },
    )
    .unwrap();
    let reader = held_reader(&copy.root);
    let mut grew = 0;
    let mut k = 0u32;
    let mut slowest = Duration::ZERO;
    let began = Instant::now();
    while began.elapsed() < Duration::from_secs(6) {
        let asked = Instant::now();
        writer.run(move |tx| write_group(tx, 0x72, k, 27)).unwrap();
        slowest = slowest.max(asked.elapsed());
        k += 1;
        grew = grew.max(wal_bytes(&copy.root));
        // the held reader still reads, while all this goes on
        let n: i64 = reader
            .query_row("SELECT COUNT(*) FROM entry", [], |r| r.get(0))
            .unwrap();
        assert!(n > 0);
    }
    let held = writer.stats();
    assert!(
        held.pinned_ms_max >= 4000,
        "the reader's 6 s hold was measured as {} ms",
        held.pinned_ms_max
    );
    drop(reader);
    for j in 0..50u32 {
        writer.run(move |tx| write_group(tx, 0x73, j, 27)).unwrap();
    }
    // PASSIVE copies the backlog back beside the writer, then the file is truncated
    let waited = Instant::now();
    while writer.stats().truncations == held.truncations
        && waited.elapsed() < Duration::from_secs(30)
    {
        std::thread::sleep(Duration::from_millis(100));
    }
    let after = writer.stats();
    eprintln!(
        "long reader: {k} jobs in 6 s, the slowest {slowest:?}; log grew to {} MB with the          reader held ({} ms measured); after it let go {} MB, truncations {}",
        grew / 1_000_000,
        held.pinned_ms_max,
        wal_bytes(&copy.root) / 1_000_000,
        after.truncations
    );
    assert!(
        after.truncations > held.truncations,
        "the file was not given back"
    );
    assert!(wal_bytes(&copy.root) < grew / 4);
    drop(writer);
    task.join();
    assert_record(&copy.root, &[]);
}

/// (Step 3) A writer process killed while its quiet checkpoint of a large log runs: SQLite's own
/// checkpoint, so the next open recovers the log, every acknowledged group is whole, and both
/// verifiers accept the record.
#[test]
fn a_writer_killed_mid_checkpoint_recovers() {
    let copy = copy("ckpt-kill");
    let mut acked_all = Vec::new();
    for (round, delay_ms) in [105u64, 120, 150, 200, 300].into_iter().enumerate() {
        let tag = 0x74 + round as u32;
        let mut child = spawn_child("burst", &copy.root, tag, 1, 400);
        let out = child.stdout.take().unwrap();
        let (lines, got) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                let _ = lines.send(line);
            }
        });
        let mut acked = Vec::new();
        loop {
            let line = got
                .recv_timeout(Duration::from_secs(120))
                .expect("the burst ends");
            let words = words_of(&line);
            match words.as_slice() {
                ["ack", t, k] => acked.push((t.parse::<u32>().unwrap(), k.parse::<u32>().unwrap())),
                ["burst", _] => break,
                _ => {}
            }
        }
        let wal = wal_bytes(&copy.root);
        std::thread::sleep(Duration::from_millis(delay_ms));
        child.kill().unwrap();
        child.wait().unwrap();
        let reopened = Instant::now();
        let (writer, task) = Writer::open(&copy.root, WriterConfig::default()).expect("reopens");
        writer
            .run(move |tx| write_group(tx, 0x7f, round as u32, 0))
            .expect("writes at once");
        let took = reopened.elapsed();
        drop(writer);
        task.join();
        eprintln!(
            "round {round}: killed {delay_ms} ms after the burst with a {} MB log; reopened and \
             wrote in {took:?}",
            wal / 1_000_000
        );
        assert_record(&copy.root, &acked);
        acked_all.extend(acked);
    }
    assert_record(&copy.root, &acked_all);
}

/// (Step 3) SQLite's own checkpoints (the policy `Store` has) still work beside the default, for
/// the bench to compare.
#[test]
fn the_inline_policy_still_writes_correctly() {
    let copy = copy("ckpt-inline");
    let (writer, task) = Writer::open(
        &copy.root,
        WriterConfig {
            checkpoints: CheckpointPolicy::Inline,
            ..WriterConfig::default()
        },
    )
    .unwrap();
    for k in 0..200u32 {
        writer.run(move |tx| write_group(tx, 0x7e, k, 9)).unwrap();
    }
    assert_eq!(writer.stats().checkpoints, 0);
    drop(writer);
    task.join();
    assert_record(&copy.root, &[]);
}

/// (Step 3) A backup while writers write. In one step from a connection of its own (what
/// `Store.snapshot` did) it holds one snapshot for the whole copy, and the checkpointer measures
/// the log held back that long. In steps from the writer's connection (`Writer::backup_to`) no
/// snapshot outlives a step, and the copy, with the commits made meanwhile, verifies.
#[test]
fn a_stepped_backup_from_the_writer_does_not_pin_the_log() {
    let copy = copy("ckpt-backup");
    let (writer, task) = Writer::open(&copy.root, WriterConfig::default()).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let writers: Vec<_> = (0..4u32)
        .map(|t| {
            let (writer, stop) = (writer.clone(), Arc::clone(&stop));
            std::thread::spawn(move || {
                let mut k = 0u32;
                while !stop.load(Ordering::Relaxed) {
                    writer
                        .run(move |tx| write_group(tx, 0x60 + t, k, 3))
                        .unwrap();
                    k += 1;
                }
            })
        })
        .collect();
    std::thread::sleep(Duration::from_millis(500));
    // before: one step, from a reader's own connection
    let one_dir = copy.dir.join("one-step");
    std::fs::create_dir_all(&one_dir).unwrap();
    let pinned_before = writer.stats().pinned_ms_max;
    let began = Instant::now();
    {
        let src = rusqlite::Connection::open_with_flags(
            copy.root.join("corpus.db"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let dst = rusqlite::Connection::open(one_dir.join("corpus.db")).unwrap();
        // SAFETY: both handles are open for the call; finish frees the backup.
        unsafe {
            use rusqlite::ffi;
            let main = c"main".as_ptr();
            let b = ffi::sqlite3_backup_init(dst.handle(), main, src.handle(), main);
            assert!(!b.is_null());
            // all pages in one step, as `Connection.backup(dest)` does: one snapshot for the copy
            assert_eq!(ffi::sqlite3_backup_step(b, -1), ffi::SQLITE_DONE);
            ffi::sqlite3_backup_finish(b);
        }
    }
    let one_ms = began.elapsed().as_millis();
    std::thread::sleep(Duration::from_millis(300));
    let pinned_one = writer.stats().pinned_ms_max;
    // after: in steps, from the writer's own connection
    let stepped_dir = copy.dir.join("stepped");
    std::fs::create_dir_all(&stepped_dir).unwrap();
    let pinned_mark = writer.stats().pinned_ms_max;
    let done = writer.backup_to(&stepped_dir.join("corpus.db")).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let pinned_after = writer.stats().pinned_ms_max;
    stop.store(true, Ordering::Relaxed);
    for w in writers {
        w.join().unwrap();
    }
    drop(writer);
    task.join();
    eprintln!(
        "backup: one step from its own connection took {one_ms} ms and the log was held back up \
         to {pinned_one} ms (from {pinned_before}); in {} steps from the writer it took {} ms, \
         with the most held back staying {pinned_after} ms (from {pinned_mark})",
        done.steps, done.millis
    );
    assert!(done.steps >= 1);
    assert_eq!(
        pinned_after, pinned_mark,
        "the stepped backup held the log back"
    );
    let (rust, python, said) = verify_both(&stepped_dir);
    assert!(rust && python, "the stepped copy does not verify: {said}");
    assert!(integrity_ok(&stepped_dir));
    assert_record(&copy.root, &[]);
}

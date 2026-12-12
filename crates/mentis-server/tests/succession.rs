//! Roadmap E13 on recorded shapes of 2026-12-10 (findings U2, U3): the liveness pass does not run
//! again work somebody already went on with, still continues what nobody did, and lapses the
//! system's own questions -- and only those -- once their premise has ended. No Work is closed.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use mentis_record::Flow;
use mentis_record::write::{Writer, WriterConfig};
use mentis_server::{dependency, supervision};
use serde_json::Value;

/// After everything the seed wrote, and quiet for long enough.
const NOW: f64 = 1_700_000_000.0 + 10_000.0;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn seeded(name: &str) -> (PathBuf, Value) {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("succession-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let exe = std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON names the oracle");
    let made = Command::new(exe)
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .arg(repo_root().join("crates/mentis-server/tests/support/succession_side.py"))
        .arg(&root)
        .output()
        .unwrap();
    assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
    (root, serde_json::from_slice(&made.stdout).unwrap())
}

fn fresh(prefix: &str) -> String {
    static N: AtomicU64 = AtomicU64::new(0);
    format!("{prefix}-{:012x}", 0xfeed_0000 + N.fetch_add(1, Ordering::Relaxed))
}

/// (cause, detail) of every act of one kind, in write order.
fn acts(writer: &Writer, act: &'static str) -> Vec<(String, Value)> {
    writer
        .run(move |tx| {
            let mut got = Vec::new();
            tx.query(
                "SELECT caused_by, detail FROM operational WHERE act = ?1 ORDER BY seq",
                &[mentis_record::Param::Text(act)],
                &mut |row| {
                    got.push((
                        row.value(0)?.text().unwrap_or("").to_owned(),
                        serde_json::from_str(row.value(1)?.text().unwrap_or("{}")).unwrap(),
                    ));
                    Ok(Flow::Continue)
                },
            )?;
            Ok(got)
        })
        .unwrap()
}

/// Every action the passes took on each request, in order, over enough passes to reach them all
/// (each acts on at most `ACT_MOST`), each later than the quiet time after the one before.
fn actions(writer: &Writer, base: &Path, process_started: f64) -> BTreeMap<String, Vec<Value>> {
    for n in 0..12 {
        let now = NOW + f64::from(n) * (supervision::QUIET_S + 1.0);
        supervision::pass(writer, base, now, process_started, &[], &fresh).unwrap();
    }
    let mut out: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for (request, detail) in acts(writer, "work-supervised") {
        out.entry(request).or_default().push(detail);
    }
    out
}

fn lapsed(writer: &Writer) -> BTreeMap<String, Value> {
    acts(writer, "expectation-met")
        .into_iter()
        .filter(|(_, d)| d["lapsed"].is_object())
        .map(|(q, d)| (q, d["lapsed"].clone()))
        .collect()
}

#[test]
fn work_somebody_went_on_with_is_not_run_again() {
    let (base, ids) = seeded("recovery");
    let id = |k: &str| ids[k].as_str().unwrap();
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let met_before = acts(&writer, "expectation-met").len();
    let did = actions(&writer, &base, ids["process_started"].as_f64().unwrap());
    let all = |k: &str| -> Vec<&str> {
        did.get(id(k)).map_or(Vec::new(), |d| d.iter().map(|a| a["action"].as_str().unwrap()).collect())
    };
    let action = |k: &str| all(k).first().copied();
    // A part continued by name and met; and a run the server died under, continued after it. Left
    // once, and not run by any later pass.
    for (stopped, by) in [("named_part", "named_redo"), ("died", "died_again")] {
        assert_eq!(all(stopped), ["left"], "{stopped}: {did:?}");
        assert_eq!(did[id(stopped)][0]["continued_by"], ids[by], "{stopped}");
    }
    // S3: the request itself continued under its own name is passed over, as it always was.
    assert_eq!(action("s3"), None, "{did:?}");
    // It ended without saying whether this was done there -- S4's own shape, work put to another
    // Participant, a continuation that never ran: somebody is asked, once, and nothing is run twice.
    for stopped in ["s4_part", "moved", "asked_other", "lost"] {
        assert_eq!(all(stopped), ["asked"], "{stopped}: {did:?}");
    }
    // Nobody went on with it; the trunk was continued for something else; another agent remarked on
    // it; or the follow-up came while it still ran: recovered as before.
    for stopped in ["alone_part", "aside_part", "filled_part", "remark_part", "died_followed"] {
        assert_eq!(action(stopped), Some("relaunch"), "{stopped}: {did:?}");
    }
    // The stopped work itself is closed by none of this.
    let closed = acts(&writer, "expectation-met");
    assert_eq!(closed.len() - met_before, lapsed(&writer).len(), "only lapses were written");
    for stopped in ["s4_part", "s3", "named_part", "died", "aside_part", "going_part"] {
        assert!(closed.iter().all(|(c, _)| c != id(stopped)), "{stopped} stays open");
    }
    drop(writer);
    task.join();
    let _ = std::fs::remove_dir_all(base);
}

/// While a continuation that may be doing the work has not ended, nothing is decided.
#[test]
fn a_continuation_still_going_is_waited_for() {
    let (base, ids) = seeded("going");
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let part = ids["going_part"].as_str().unwrap();
    for n in 0..6 {
        // This server began the continuation's run, so it is not read as abandoned.
        supervision::pass(&writer, &base, NOW + f64::from(n), 0.0, &[], &fresh).unwrap();
    }
    assert!(acts(&writer, "work-supervised").iter().all(|(r, _)| r != part));
    drop(writer);
    task.join();
    let _ = std::fs::remove_dir_all(base);
}

/// The owner's Needs You, as the page reads it (`home.asking_owner`).
fn needs_you(base: &Path) -> Vec<String> {
    let exe = std::env::var_os("MENTIS_PARITY_PYTHON").unwrap();
    let said = Command::new(exe)
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONIOENCODING", "utf-8")
        .arg("-c")
        .arg(
            "import json, sys\nfrom mentis.api import brain, open_corpus\n\
             cv = brain(open_corpus(sys.argv[1])).conversations\n\
             from mentis.conversation.owner import _owner\nme = _owner(cv)\n\
             print(json.dumps([a['id'] for a in cv.corpus.operational(act='expectation-recorded')\n\
             \x20   if (s := cv.expectation_state(a['id']))['expected_of'] == me and not s['response_present']]))",
        )
        .arg(base)
        .output()
        .unwrap();
    assert!(said.status.success(), "{}", String::from_utf8_lossy(&said.stderr));
    serde_json::from_slice(&said.stdout).unwrap()
}

#[test]
fn the_systems_questions_lapse_when_their_premise_has_ended() {
    let (base, ids) = seeded("questions");
    let id = |k: &str| ids[k].as_str().unwrap().to_owned();
    let before = needs_you(&base);
    for q in ["q_met_q", "q_continued_q", "q_ran_q", "q_still_q", "own_q"] {
        assert!(before.contains(&id(q)), "{q} is asked of the owner first");
    }
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let first = supervision::pass(&writer, &base, NOW, 0.0, &[], &fresh).unwrap();
    assert_eq!(first.lapsed, 3, "{first:?}");
    let closed = lapsed(&writer);
    let asked: Vec<&String> = closed.keys().collect();
    let mut expected = vec![id("q_met_q"), id("q_continued_q"), id("q_ran_q")];
    expected.sort();
    assert_eq!(asked, expected.iter().collect::<Vec<_>>(), "{closed:?}");
    assert!(closed.values().all(|l| l["reason"] == "premise-ended"));
    assert_eq!(closed[&id("q_continued_q")]["evidence"], ids["q_continued_again"]);
    assert_eq!(closed[&id("q_ran_q")]["work"], ids["q_ran"]);
    // Once, however often it is read.
    let again = supervision::pass(&writer, &base, NOW, 0.0, &[], &fresh).unwrap();
    assert_eq!(again.lapsed, 0);
    drop(writer);
    task.join();
    let after = needs_you(&base);
    for gone in &expected {
        assert!(!after.contains(gone), "{gone} no longer needs the owner");
    }
    assert!(after.contains(&id("q_still_q")), "the work still stands stopped");
    assert!(after.contains(&id("own_q")), "an agent's own question is untouched");
    let _ = std::fs::remove_dir_all(base);
}

/// The question is closed when the continuation's run ends, not only at the next pass.
#[test]
fn a_runs_end_lapses_the_questions_of_the_work_it_continues() {
    let (base, ids) = seeded("end");
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let ended = ids["q_continued_again"].as_str().unwrap();
    dependency::after_end(&writer, &base, ended, NOW, Box::new(fresh)).unwrap();
    let closed = lapsed(&writer);
    assert_eq!(closed.keys().collect::<Vec<_>>(), vec![ids["q_continued_q"].as_str().unwrap()]);
    drop(writer);
    task.join();
    let _ = std::fs::remove_dir_all(base);
}

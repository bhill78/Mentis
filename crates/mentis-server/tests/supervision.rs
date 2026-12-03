//! The liveness pass (`mentis_server::supervision`, part (c)) holds to its stated bounds
//! (`docs/background-work.md`): at most `ACT_MOST` requests acted on per pass, at most
//! `RELAUNCH_ATTEMPTS` continuations of one request over every pass (counted from the record), a
//! stall acted on once, nothing at all when the owner turned it off, and no pass sooner than
//! `PASS_EVERY_S` after the last.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use mentis_record::write::{Writer, WriterConfig};
use mentis_record::{Flow, Param};
use mentis_server::supervision;
use serde_json::Value;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn python() -> Command {
    let exe =
        std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON names the oracle");
    let mut c = Command::new(exe);
    c.current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8");
    if let Some(fixtures) = std::env::var_os("MENTIS_R1_FIXTURES") {
        c.env(
            "MENTIS_FLUID_DIST",
            PathBuf::from(fixtures).join("py-b8e324c/apps/fluid-web/dist"),
        );
    }
    c
}

/// The resumption seed: requests @Coach carries, several with a run the record says is going.
fn seeded(name: &str) -> (PathBuf, Value) {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("supervision-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let made = python()
        .arg("-c")
        .arg("import sys\nfrom mentis.api import create_corpus\ncreate_corpus(sys.argv[1]).close()")
        .arg(&root)
        .output()
        .unwrap();
    assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
    let script = repo_root().join("crates/mentis-server/tests/support/resumption_side.py");
    let done = python().arg(script).arg("seed").arg(&root).output().unwrap();
    assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
    (root, serde_json::from_slice(&done.stdout).unwrap())
}

/// (request, action) of every `work-supervised` act.
fn supervised(writer: &Writer) -> Vec<(String, String)> {
    writer
        .run(|tx| {
            let mut got = Vec::new();
            tx.query(
                "SELECT caused_by, json_extract(detail, '$.action') FROM operational \
                 WHERE act = 'work-supervised' ORDER BY seq",
                &[],
                &mut |row| {
                    got.push((
                        row.value(0)?.text().unwrap_or("").to_owned(),
                        row.value(1)?.text().unwrap_or("").to_owned(),
                    ));
                    Ok(Flow::Continue)
                },
            )?;
            Ok(got)
        })
        .unwrap()
}

fn count(writer: &Writer, act: &'static str) -> i64 {
    writer
        .run(move |tx| {
            let mut n = 0;
            tx.query(
                "SELECT count(*) FROM operational WHERE act = ?1",
                &[Param::Text(act)],
                &mut |row| {
                    n = row.value(0)?.integer().unwrap_or(0);
                    Ok(Flow::Stop)
                },
            )?;
            Ok(n)
        })
        .unwrap()
}

fn fresh(prefix: &str) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    format!("{prefix}-sv{:08}", N.fetch_add(1, Ordering::Relaxed))
}

#[test]
fn the_liveness_pass_keeps_to_its_bounds() {
    let (base, _ids) = seeded("bounds");
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    // The seed's clock starts at 1_700_000_000; this process "began" after all of it, and holds
    // no run, so every run the record says is going was abandoned.
    let mut now = 1_700_000_000.0 + 10_000.0;
    let started = now;
    let first = supervision::pass(&writer, &base, now, started, &[], &fresh).unwrap();
    assert!(first.enabled);
    assert!(first.read <= supervision::READ_MOST);
    let after_one = supervised(&writer);
    assert!(!after_one.is_empty(), "the seed has abandoned runs: {first:?}");
    assert!(
        after_one.len() <= supervision::ACT_MOST,
        "one pass acts on at most {} requests: {after_one:?}",
        supervision::ACT_MOST
    );
    assert!(first.relaunch.len() + first.dispatch.len() <= after_one.len(), "{first:?} {after_one:?}");
    // The same moment again: what was acted on is quiet now and is not acted on again; the pass
    // takes the next stalls, within the same bound.
    let again = supervision::pass(&writer, &base, now, started, &[], &fresh).unwrap();
    let first_requests: Vec<&String> = first.relaunch.iter().map(|(r, _, _)| r).collect();
    assert!(
        again.relaunch.iter().all(|(r, _, _)| !first_requests.contains(&r)),
        "{again:?}"
    );
    assert!(again.relaunch.len() + again.dispatch.len() <= supervision::ACT_MOST);
    // Ten passes, each later than the quiet time (as if the server restarted between them): no
    // request is continued more than twice, and no pass acts on more than ACT_MOST.
    for _ in 0..10 {
        now += supervision::QUIET_S + 1.0;
        let before = supervised(&writer).len();
        let done = supervision::pass(&writer, &base, now, now, &[], &fresh).unwrap();
        assert!(supervised(&writer).len() - before <= supervision::ACT_MOST, "{done:?}");
    }
    let mut relaunches: BTreeMap<String, usize> = BTreeMap::new();
    for (request, action) in supervised(&writer) {
        if action == "relaunch" {
            *relaunches.entry(request).or_default() += 1;
        }
    }
    assert!(
        relaunches.values().all(|n| *n <= supervision::RELAUNCH_ATTEMPTS),
        "{relaunches:?}"
    );
    // The owner turns it off: a pass reads that and does nothing.
    let off = supervision::owner_set(
        &writer,
        &serde_json::json!({"enabled": false, "because": "not now"}),
        now,
        fresh("opr"),
    )
    .unwrap()
    .unwrap();
    assert_eq!(off["enabled"], false);
    let written = count(&writer, "work-supervised") + count(&writer, "delivery-failed");
    now += supervision::QUIET_S * 10.0;
    let idle = supervision::pass(&writer, &base, now, now, &[], &fresh).unwrap();
    assert!(!idle.enabled && idle.read == 0 && idle.acted == 0, "{idle:?}");
    assert_eq!(
        count(&writer, "work-supervised") + count(&writer, "delivery-failed"),
        written
    );
    // No reason, no setting.
    let refused = supervision::owner_set(&writer, &serde_json::json!({"enabled": true}), now, fresh("opr"))
        .unwrap();
    assert!(refused.is_err());
    drop(writer);
    task.join();
}

#[test]
fn a_run_this_process_holds_or_began_is_never_abandoned() {
    let (base, _ids) = seeded("held");
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let now = 1_700_000_000.0 + 10_000.0;
    // This process began before every run in the seed: none of them is abandoned, so the pass
    // records no run's end of its own.
    supervision::pass(&writer, &base, now, 1_600_000_000.0, &[], &fresh).unwrap();
    let own_ends = writer
        .run(|tx| {
            let mut n = 0;
            tx.query(
                "SELECT count(*) FROM operational WHERE act = 'delivery-failed'                  AND json_extract(detail, '$.supervisor') = 1",
                &[],
                &mut |row| {
                    n = row.value(0)?.integer().unwrap_or(0);
                    Ok(Flow::Stop)
                },
            )?;
            Ok(n)
        })
        .unwrap();
    assert_eq!(own_ends, 0);
    drop(writer);
    task.join();
}

#[test]
fn a_pass_is_never_sooner_than_its_cadence() {
    assert!(supervision::due(None, 0.0));
    assert!(!supervision::due(Some(1000.0), 1000.0 + supervision::PASS_EVERY_S - 1.0));
    assert!(supervision::due(Some(1000.0), 1000.0 + supervision::PASS_EVERY_S));
    assert_eq!(supervision::PASS_EVERY_S, 900.0);
    assert_eq!(supervision::READ_MOST, 200);
    assert_eq!(supervision::ACT_MOST, 5);
    assert_eq!(supervision::RELAUNCH_ATTEMPTS, 2);
    assert!(supervision::RECENT.contains("LIMIT 200"));
}

/// Part (d): a continuation contract continues open work once per run end, at most `runs_most`
/// times, then ends once and puts one question to the owner (no coordinator recorded); a contract
/// past its deadline continues nothing.
#[test]
fn a_continuation_contract_keeps_to_its_bound() {
    use mentis_server::dependency;
    let (base, ids) = seeded("contract");
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let bare = ids["bare"].as_str().unwrap().to_owned();
    let at = 1_700_000_000.0 + 10_000.0;
    let bound = |work: &str, body: Value, at: f64| {
        dependency::owner_coordinate(&writer, &base, work.to_owned(), &body, at, Box::new(fresh))
            .unwrap()
    };
    assert!(bound(&bare, serde_json::json!({"action": "bound", "runs_most": 2, "pause_s": 60,
        "deadline_s": 3600, "because": "keep it moving"}), at).is_ok());
    let end = |now: f64| dependency::after_end(&writer, &base, &bare, now, Box::new(fresh)).unwrap();
    let one = end(at + 1.0);
    let (request, pause, _) = one.continue_after.clone().expect("continued once");
    assert_eq!((request.as_str(), pause), (bare.as_str(), 60.0));
    let two = end(at + 2.0);
    assert!(two.continue_after.is_some(), "continued twice: {two:?}");
    let three = end(at + 3.0);
    assert!(three.continue_after.is_none(), "runs_most reached: {three:?}");
    let four = end(at + 4.0);
    assert_eq!(four, dependency::AfterEnd::default(), "ended once, nothing more: {four:?}");
    assert_eq!(count(&writer, "work-continued"), 2);
    assert_eq!(count(&writer, "assignment-ended"), 1);
    // A deadline already passed at a run's end: nothing continues.
    let other = ids["ran_c"].as_str().unwrap().to_owned();
    assert!(bound(&other, serde_json::json!({"action": "bound", "deadline_s": 1, "because": "short"}), at).is_ok());
    let late = dependency::after_end(&writer, &base, &other, at + 100.0, Box::new(fresh)).unwrap();
    assert!(late.continue_after.is_none(), "{late:?}");
    assert_eq!(count(&writer, "work-continued"), 2);
    drop(writer);
    task.join();
}

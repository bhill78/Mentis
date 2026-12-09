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

/// P2a: process ownership is not proof of liveness forever. A run whose runtime feed has emitted
/// nothing within the bound is shown in Activity / Needs You and cancelled after that report.
#[test]
fn a_held_run_with_no_runtime_event_is_reported_stale_and_cancelled() {
    let (base, ids) = seeded("held-stale");
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let work = ids["credential"].as_str().unwrap().to_owned();
    let at = 1_700_010_000.0;
    append(&writer, "opr-held-stale", at, "execution-started", "E-held-stale", &work,
        serde_json::json!({}));
    let probe = work.clone();
    writer.run(move |tx| {
        let mut recent = false;
        tx.query(supervision::RECENT, &[], &mut |row| {
            recent |= row.value(0)?.text() == Some(probe.as_str());
            Ok(Flow::Continue)
        })?;
        assert!(recent, "stale probe request is in the bounded candidate set");
        Ok(())
    }).unwrap();
    let now = at + supervision::HELD_STALE_S + 1.0;
    let done = supervision::pass(&writer, &base, now, at - 1.0, &[supervision::HeldRun {
        start: "opr-held-stale".into(), last_event_at: at,
    }], &fresh).unwrap();
    assert_eq!(done.cancel, ["opr-held-stale"], "{done:?}");
    assert!(supervised(&writer).iter().any(|(request, action)|
        request == &work && action == "asked"));
    drop(writer);
    task.join();
}

/// A process-owned run is a bounded candidate in its own right. It cannot disappear merely
/// because 200 later requests displaced its request from the ordinary recent-work scan.
#[test]
fn a_stale_held_run_is_checked_after_its_request_leaves_the_newest_200() {
    let (base, ids) = seeded("held-stale-displaced");
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let work = ids["credential"].as_str().unwrap().to_owned();
    let at = 1_700_010_000.0;
    append(&writer, "opr-held-displaced", at, "execution-started", "E-held-displaced", &work,
        serde_json::json!({}));
    writer.run(move |tx| {
        for n in 0..supervision::READ_MOST {
            tx.append_act(&mentis_record::write::ActRecord {
                id: format!("opr-later-{n:03}"),
                at: at + 1.0 + n as f64,
                actor: "mentis".into(),
                act: "expectation-recorded".into(),
                detail: mentis_record::pyjson::loads(r#"{"expects":"result"}"#),
                ..mentis_record::write::ActRecord::default()
            })?;
        }
        Ok(())
    }).unwrap();
    let probe = work.clone();
    writer.run(move |tx| {
        let mut recent = false;
        tx.query(supervision::RECENT, &[], &mut |row| {
            recent |= row.value(0)?.text() == Some(probe.as_str());
            Ok(Flow::Continue)
        })?;
        assert!(!recent, "the test must displace the held run's request");
        Ok(())
    }).unwrap();
    let done = supervision::pass(
        &writer,
        &base,
        at + supervision::HELD_STALE_S + supervision::READ_MOST as f64 + 2.0,
        at - 1.0,
        &[supervision::HeldRun {
            start: "opr-held-displaced".into(),
            last_event_at: at,
        }],
        &fresh,
    ).unwrap();
    assert_eq!(done.cancel, ["opr-held-displaced"], "{done:?}");
    assert!(supervised(&writer).iter().any(|(request, action)|
        request == &work && action == "asked"));
    drop(writer);
    task.join();
}

/// The recent-work time window bounds ordinary recovery, never process liveness. A held run is
/// still reported and cancelled when its request is older than that window.
#[test]
fn a_stale_held_run_is_checked_after_its_request_leaves_the_72_hour_window() {
    let (base, ids) = seeded("held-stale-old");
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let work = ids["credential"].as_str().unwrap().to_owned();
    let now = 1_700_000_000.0 + supervision::WINDOW_S + 10_000.0;
    let last_event = now - supervision::HELD_STALE_S - 1.0;
    append(&writer, "opr-held-old", last_event, "execution-started", "E-held-old", &work,
        serde_json::json!({}));
    let done = supervision::pass(
        &writer,
        &base,
        now,
        last_event - 1.0,
        &[supervision::HeldRun {
            start: "opr-held-old".into(),
            last_event_at: last_event,
        }],
        &fresh,
    ).unwrap();
    assert_eq!(done.cancel, ["opr-held-old"], "{done:?}");
    assert!(supervised(&writer).iter().any(|(request, action)|
        request == &work && action == "asked"));
    drop(writer);
    task.join();
}

/// P2b: a learning evaluation is a small bounded reading, so an idle carrier is reported and
/// ended sooner than ordinary work instead of lingering as a running evaluation.
#[test]
fn an_idle_learning_evaluation_does_not_linger_as_a_running_run() {
    let (base, ids) = seeded("learning-stale");
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let at = 1_700_010_000.0;
    let actor = ids["coach"].as_str().unwrap().to_owned();
    let conversation = ids["c1"].as_str().unwrap().to_owned();
    let parent = ids["bare"].as_str().unwrap().to_owned();
    let turn = ids["bare_turn"].as_str().unwrap().to_owned();
    writer.run(move |tx| tx.append_act(&mentis_record::write::ActRecord {
        id: "opr-learning-stale".into(), at, actor, act: "expectation-recorded".into(),
        conversation: Some(conversation), turn: Some(turn), caused_by: Some(parent),
        detail: mentis_record::pyjson::loads(r#"{"expects":"result","learning_evaluation":true}"#),
        ..mentis_record::write::ActRecord::default()
    })).unwrap();
    append(&writer, "opr-learning-run", at + 1.0, "execution-started", "E-learning",
        "opr-learning-stale", serde_json::json!({}));
    let now = at + 1.0 + supervision::LEARNING_STALE_S + 1.0;
    let done = supervision::pass(&writer, &base, now, at, &[supervision::HeldRun {
        start: "opr-learning-run".into(), last_event_at: at + 1.0,
    }], &fresh).unwrap();
    assert_eq!(done.cancel, ["opr-learning-run"], "{done:?}");
    assert!(supervised(&writer).iter().any(|(work, action)|
        work == "opr-learning-stale" && action == "asked"));
    assert!(supervision::LEARNING_STALE_S < supervision::HELD_STALE_S);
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

/// Append one act as a test's own record of a run (a start, an end under it).
fn append(writer: &Writer, id: &str, at: f64, act: &str, exe: &str, caused_by: &str, detail: Value) {
    let (id, act, exe, caused_by) = (id.to_owned(), act.to_owned(), exe.to_owned(), caused_by.to_owned());
    let detail = mentis_record::pyjson::loads(&detail.to_string());
    writer
        .run(move |tx| {
            tx.append_act(&mentis_record::write::ActRecord {
                id,
                at,
                actor: "mentis".into(),
                act,
                execution: Some(exe),
                runtime: Some("claude".into()),
                caused_by: Some(caused_by),
                detail,
                ..mentis_record::write::ActRecord::default()
            })
        })
        .unwrap();
}

/// E-7b: authentication is not a transient interruption. Once quiet, it is shown in Activity and
/// asked of the coordinator/owner immediately; retrying the same unusable credential is forbidden.
#[test]
fn a_credential_failure_is_reported_instead_of_silently_retried() {
    let (base, ids) = seeded("credential-failure");
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    // The fixture keeps this otherwise untouched request newest, so the bounded pass must inspect
    // this real request before spending its action budget on older abandoned work.
    let work = ids["credential"].as_str().unwrap().to_owned();
    let at = 1_700_100_000.0;
    append(&writer, "opr-auth-start", at, "execution-started", "E-auth", &work,
        serde_json::json!({}));
    append(&writer, "opr-auth-end", at + 1.0, "delivery-failed", "E-auth", "opr-auth-start",
        serde_json::json!({"error": {"kind": "auth_required", "message": "OAuth expired"},
                           "runtime_evidence": {"error_kind": "auth_required"}}));
    let now = at + supervision::QUIET_S + 2.0;
    let done = supervision::pass(&writer, &base, now, now, &[], &fresh).unwrap();
    assert!(done.relaunch.iter().all(|(request, _, _)| request != &work), "{work}: {done:?}");
    // A question to an agent coordinator is dispatched; this request has none, so its question
    // goes to the human owner as Needs You and intentionally is not in `done.dispatch`.
    assert!(supervised(&writer).iter().any(|(request, action)|
        request == &work && action == "asked"));
    drop(writer);
    task.join();
}

/// rev2 F2: a bounded continuation whose start was lost (the server restarted during its pause)
/// is seen by the liveness pass once its pause and the quiet time have passed, and continued once
/// -- never sooner, and never twice for the same continuation.
#[test]
fn a_lost_continuation_is_seen_by_the_pass() {
    use mentis_server::dependency;
    let (base, ids) = seeded("lostcont");
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    // A piece handed back late in the seed, so it is among the newest READ_MOST requests a pass
    // reads (the seed records more than that).
    let work = ids["held_c"].as_str().unwrap().to_owned();
    let newest: Vec<String> = writer
        .run(|tx| {
            let mut got = Vec::new();
            tx.query(supervision::RECENT, &[], &mut |row| {
                got.push(row.value(0)?.text().unwrap_or("").to_owned());
                Ok(Flow::Continue)
            })?;
            Ok(got)
        })
        .unwrap();
    assert!(newest.contains(&work), "the probe's work is within what a pass reads");
    let at = 1_700_000_000.0 + 10_000.0;
    assert!(dependency::owner_coordinate(&writer, &base, work.clone(),
        &serde_json::json!({"action": "bound", "runs_most": 5, "pause_s": 60,
            "deadline_s": 72000, "because": "keep it moving"}), at, Box::new(fresh)).unwrap().is_ok());
    let after = dependency::after_end(&writer, &base, &work, at + 1.0, Box::new(fresh)).unwrap();
    assert!(after.continue_after.is_some(), "{after:?}");
    // The pause is lost: nothing is dispatched. Within pause + QUIET_S nothing is done.
    let early = at + 1.0 + 60.0 + supervision::QUIET_S - 5.0;
    supervision::pass(&writer, &base, early, early, &[], &fresh).unwrap();
    assert!(supervised(&writer).iter().all(|(r, _)| *r != work), "too soon");
    // Twenty later passes, each as if after a restart.
    let mut now = at + 2.0;
    let mut relaunched = 0;
    for _ in 0..20 {
        now += supervision::QUIET_S * 2.0;
        let done = supervision::pass(&writer, &base, now, now, &[], &fresh).unwrap();
        relaunched += done.relaunch.iter().filter(|(r, from, _)| *r == work && from.is_none()).count();
    }
    let on_it: Vec<_> = supervised(&writer).into_iter().filter(|(r, _)| *r == work).collect();
    assert_eq!(on_it, vec![(work.clone(), "relaunch".to_owned())], "continued once, by the record");
    assert_eq!(relaunched, 1);
    drop(writer);
    task.join();
}

/// rev2 F3: the causes the pass records are in the outcomecause shape (`certainty: finding`, one
/// evidence record id as a string); the owner's word alone turns it off (n4).
#[test]
fn the_pass_records_causes_in_the_outcomecause_shape() {
    let (base, ids) = seeded("causes");
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let now = 1_700_000_000.0 + 10_000.0;
    // Somebody other than the owner says "off": passed over.
    let coach = ids["coach"].as_str().unwrap().to_owned();
    writer
        .run(move |tx| {
            tx.append_act(&mentis_record::write::ActRecord {
                id: "opr-not-the-owner".into(),
                at: now,
                actor: coach,
                act: "supervision-set".into(),
                because: Some("not mine to say".into()),
                detail: mentis_record::pyjson::loads(r#"{"enabled": false}"#),
                ..mentis_record::write::ActRecord::default()
            })
        })
        .unwrap();
    let done = supervision::pass(&writer, &base, now, now, &[], &fresh).unwrap();
    assert!(done.enabled, "only the owner turns it off");
    let causes = writer
        .run(|tx| {
            let mut got = Vec::new();
            tx.query(
                "SELECT json_extract(detail, '$.causes') FROM operational \
                 WHERE act = 'delivery-failed' AND json_extract(detail, '$.supervisor') = 1",
                &[],
                &mut |row| {
                    got.push(row.value(0)?.text().unwrap_or("").to_owned());
                    Ok(Flow::Continue)
                },
            )?;
            Ok(got)
        })
        .unwrap();
    assert!(!causes.is_empty(), "the seed has abandoned runs");
    for c in causes {
        let c: Value = serde_json::from_str(&c).unwrap();
        let list = c.as_array().unwrap();
        assert_eq!(list.len(), 1, "{c}");
        assert_eq!(list[0]["kind"], "environment", "{c}");
        assert_eq!(list[0]["certainty"], "finding", "{c}");
        assert!(list[0]["evidence"].is_string(), "{c}");
    }
    drop(writer);
    task.join();
}

/// A run that ended, before the one this process holds, is never read as abandoned: a run's end
/// is recorded under its start, and the whole of the request's record says which run is going.
#[test]
fn an_ended_earlier_run_is_never_called_abandoned() {
    let (base, ids) = seeded("earlier");
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let bare = ids["bare"].as_str().unwrap().to_owned();
    let now = 1_700_000_000.0 + 10_000.0;
    append(&writer, "opr-bare-second", now - 10.0, "execution-started", "E-bare-2", &bare, serde_json::json!({}));
    let done = supervision::pass(&writer, &base, now, now + 100.0, &[supervision::HeldRun {
        start: "opr-bare-second".to_owned(), last_event_at: now,
    }], &fresh)
        .unwrap();
    assert!(done.relaunch.iter().all(|(r, _, _)| *r != bare), "{done:?}");
    assert!(supervised(&writer).iter().all(|(r, _)| *r != bare), "the earlier run ended; the second is held");
    drop(writer);
    task.join();
}

/// rev2 n1: two consecutive failed run ends for the same reason end a continuation contract (the
/// ends are recorded under each run's start).
#[test]
fn two_failed_runs_end_a_contract() {
    use mentis_server::dependency;
    let (base, ids) = seeded("failing");
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let bare = ids["bare"].as_str().unwrap().to_owned();
    let at = 1_700_000_000.0 + 10_000.0;
    assert!(dependency::owner_coordinate(&writer, &base, bare.clone(),
        &serde_json::json!({"action": "bound", "runs_most": 5, "pause_s": 60,
            "deadline_s": 72000, "because": "keep it moving"}), at, Box::new(fresh)).unwrap().is_ok());
    for (n, t) in [(1, at + 10.0), (2, at + 20.0)] {
        let start = format!("opr-fail-start-{n}");
        let exe = format!("E-bare-fail-{n}");
        append(&writer, &start, t, "execution-started", &exe, &bare, serde_json::json!({}));
        append(&writer, &format!("opr-fail-end-{n}"), t + 1.0, "delivery-failed", &exe, &start,
            serde_json::json!({"terminal": "interrupted"}));
    }
    let after = dependency::after_end(&writer, &base, &bare, at + 30.0, Box::new(fresh)).unwrap();
    assert!(after.continue_after.is_none(), "{after:?}");
    assert_eq!(count(&writer, "assignment-ended"), 1);
    assert_eq!(count(&writer, "work-continued"), 0);
    drop(writer);
    task.join();
}

/// S5 on TEST (12-03): a run relaunched by the liveness pass was told only the request's words,
/// so the agent repeated the long step its interrupted run had begun. The relaunch is now told as a
/// restart: the composed task says the liveness pass continued it, why, and that it checks the
/// record before repeating a step. Once a run of it has started, a later start is not told so.
#[test]
fn a_relaunched_run_is_told_its_earlier_run_was_interrupted() {
    let (base, _ids) = seeded("relaunch-told");
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let now = 1_700_000_000.0 + 10_000.0;
    let done = supervision::pass(&writer, &base, now, now, &[], &fresh).unwrap();
    let (request, resumed_from, because) = done
        .relaunch
        .iter()
        .find(|(_, resumed_from, _)| resumed_from.is_none())
        .cloned()
        .expect("the seed has an abandoned run the pass continues");
    assert!(resumed_from.is_none());
    let authored = mentis_server::mars::admission::read(&writer, &base, request.clone()).unwrap();
    let restarted = authored.restarted.clone().expect("a relaunch is told as a restart");
    assert!(restarted.notice.contains("liveness pass"), "{}", restarted.notice);
    assert!(restarted.notice.contains("interrupted before it finished"), "{}", restarted.notice);
    assert!(restarted.notice.contains("before you repeat any step"), "{}", restarted.notice);
    assert_eq!(restarted.because, because);
    let prompt = mentis_server::mars::prompt::compose(&authored).unwrap();
    let text = prompt.full;
    assert!(text.contains("continued by Mentis's liveness pass"), "{text}");
    // A run of it starts: the relaunch has been told, and is not told again.
    append(&writer, &fresh("opr"), now + 1.0, "execution-started", &fresh("exe"), &request,
           serde_json::json!({"continuity": ["started fresh"]}));
    let later = mentis_server::mars::admission::read(&writer, &base, request.clone()).unwrap();
    assert!(later.restarted.is_none(), "{:?}", later.restarted);
    drop(writer);
    task.join();
}

/// A lost bounded continuation is relaunched by the pass; no run of it was interrupted, so the
/// relaunched run is told its continuation was not started, never that a run was interrupted
/// (rev2 run 11, F1; kept from rev2's probe).
#[test]
fn a_relaunched_lost_continuation_is_not_told_a_run_was_interrupted() {
    use mentis_server::dependency;
    let (base, ids) = seeded("lostcontnotice");
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let work = ids["held_c"].as_str().unwrap().to_owned();
    let at = 1_700_000_000.0 + 10_000.0;
    assert!(dependency::owner_coordinate(&writer, &base, work.clone(),
        &serde_json::json!({"action": "bound", "runs_most": 5, "pause_s": 60,
            "deadline_s": 72000, "because": "keep it moving"}), at, Box::new(fresh)).unwrap().is_ok());
    let after = dependency::after_end(&writer, &base, &work, at + 1.0, Box::new(fresh)).unwrap();
    assert!(after.continue_after.is_some(), "{after:?}");
    let mut now = at + 2.0;
    let mut because = None;
    for _ in 0..20 {
        now += supervision::QUIET_S * 2.0;
        let done = supervision::pass(&writer, &base, now, now, &[], &fresh).unwrap();
        if let Some((_, _, b)) = done.relaunch.iter().find(|(r, _, _)| *r == work) {
            because = Some(b.clone());
        }
    }
    let because = because.expect("the pass continued the lost continuation");
    eprintln!("RELAUNCH because: {because}");
    let authored = mentis_server::mars::admission::read(&writer, &base, work.clone()).unwrap();
    let notice = authored.restarted.as_ref().map(|r| r.notice.clone()).unwrap_or_default();
    eprintln!("NOTICE: {notice}");
    assert!(!notice.contains("interrupted"), "told a false interruption: {notice}");
    assert!(
        notice.contains("Its bounded continuation was recorded but no run of it started."),
        "{notice}"
    );
    drop(writer);
    task.join();
}

/// Delivery observability (A-1): an abandoned run's end says whether its prompt was handed to MARS.
/// Only a `prompt-sent` receipt under its start says `sent`; without one it is `uncertain` (a crash
/// between the start and the send leaves no receipt), and the run's retrieval is said to be lost.
/// Two seeds: one where every going run has a receipt, one where none has.
#[test]
fn an_abandoned_runs_end_says_whether_its_prompt_was_sent() {
    for (name, receipts) in [("sent-yes", true), ("sent-no", false)] {
        let (base, _) = seeded(name);
        let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
        let now = 1_700_000_000.0 + 10_000.0;
        let open: Vec<(String, String)> = writer
            .run(|tx| {
                let mut got = Vec::new();
                tx.query(
                    "SELECT s.id, COALESCE(s.execution, '') FROM operational s \
                     WHERE s.act = 'execution-started' AND NOT EXISTS (SELECT 1 FROM operational e \
                       WHERE e.caused_by = s.id AND e.act IN ('result-returned', 'delivery-failed')) \
                     ORDER BY s.seq",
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
            .unwrap();
        assert!(!open.is_empty(), "the seed has going runs");
        if receipts {
            for (n, (start, exe)) in open.iter().enumerate() {
                append(&writer, &format!("opr-receipt-{n}"), now - 5.0, "prompt-sent", exe, start,
                    serde_json::json!({"payload": "full", "sha256": "0".repeat(64), "bytes": 1,
                                       "manifest_ok": true}));
            }
        }
        supervision::pass(&writer, &base, now, now, &[], &fresh).unwrap();
        let ends: Vec<(String, String)> = writer
            .run(|tx| {
                let mut got = Vec::new();
                tx.query(
                    "SELECT json_extract(detail, '$.sent'), \
                     CAST(json_extract(detail, '$.retrieval.lost') AS TEXT) FROM operational \
                     WHERE act = 'delivery-failed' AND json_extract(detail, '$.supervisor') = 1",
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
            .unwrap();
        assert!(!ends.is_empty(), "{name}: the seed has abandoned runs");
        let said = if receipts { "sent" } else { "uncertain" };
        assert!(ends.iter().all(|(sent, _)| sent == said), "{name}: {ends:?}");
        assert!(ends.iter().all(|(_, lost)| lost == "1"), "{name}: retrieval said lost: {ends:?}");
        drop(writer);
        task.join();
    }
}

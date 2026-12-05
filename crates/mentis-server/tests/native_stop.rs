//! A native owner stop parks the complete request line before cancelling its exact live runs.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use mentis_record::write::{Writer, WriterConfig};
use mentis_record::{Flow, Param};
use mentis_server::mars::Cancellation;
use mentis_server::mars::control::Control;
use mentis_server::mars::policy::NativeReleasePolicy;
use mentis_server::mars::stop::{NativeOwnerStop, NativeRunStop};
use serde_json::Value;

static NEXT_BRAIN: AtomicUsize = AtomicUsize::new(0);

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn python() -> Command {
    let executable =
        std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON names the oracle");
    let mut command = Command::new(executable);
    command
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8");
    command
}

fn seeded() -> (PathBuf, Value) {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "native-stop-{}-{}",
        std::process::id(),
        NEXT_BRAIN.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&root);
    let made = python()
        .arg("-c")
        .arg("import sys\nfrom mentis.api import create_corpus\ncreate_corpus(sys.argv[1]).close()")
        .arg(&root)
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    let script = repo_root().join("crates/mentis-server/tests/support/native_stop_side.py");
    let seeded = python().arg(script).arg(&root).output().unwrap();
    assert!(
        seeded.status.success(),
        "{}",
        String::from_utf8_lossy(&seeded.stderr)
    );
    (root, serde_json::from_slice(&seeded.stdout).unwrap())
}

#[test]
fn one_run_stop_cancels_and_flushes_the_owner_ask() {
    let (root, seeded) = seeded();
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let control = Control::default();
    let cancellation = Cancellation::default();
    let run = text(&seeded, "root_run");
    let request = text(&seeded, "root_request");
    let guard = control
        .register(&run, &request, cancellation.clone())
        .unwrap();

    let stopped = NativeRunStop {
        writer: writer.clone(),
        control: control.clone(),
        root: root.clone(),
        run: run.clone(),
        at: 1_796_001_100.0,
        because: "Stop only this run.".into(),
        id: "opr-native-one-run-stop".into(),
    }
    .commit()
    .unwrap();
    assert!(stopped.asked);
    assert_eq!(stopped.request.as_deref(), Some(request.as_str()));
    assert_eq!(
        stopped.asked_act.as_deref(),
        Some("opr-native-one-run-stop")
    );
    assert_eq!(stopped.evidence_error, None);
    assert!(cancellation.is_cancelled());
    assert_eq!(count(&writer, "execution-stop-asked"), 1);

    drop(guard);
    let gone = NativeRunStop {
        writer: writer.clone(),
        control: control.clone(),
        root: root.clone(),
        run,
        at: 1_796_001_101.0,
        because: String::new(),
        id: "opr-native-gone-run-stop".into(),
    }
    .commit()
    .unwrap();
    assert!(!gone.asked);
    assert_eq!(count(&writer, "execution-stop-asked"), 1);

    let unknown = NativeRunStop {
        writer: writer.clone(),
        control,
        root: root.clone(),
        run: "opr-not-a-run".into(),
        at: 1_796_001_102.0,
        because: String::new(),
        id: "opr-native-unknown-run-stop".into(),
    }
    .commit()
    .unwrap_err();
    assert_eq!(unknown, "'opr-not-a-run' is not a recorded run");
    assert_eq!(count(&writer, "execution-stop-asked"), 1);

    drop(writer);
    task.join();
    std::fs::remove_dir_all(root).unwrap();
}

fn text(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap().to_owned()
}

fn count(writer: &Writer, act: &str) -> i64 {
    let act = act.to_owned();
    writer
        .run(move |tx| {
            let mut count = 0;
            tx.query(
                "SELECT COUNT(*) FROM operational WHERE act = ?1",
                &[Param::Text(&act)],
                &mut |row| {
                    count = row.value(0)?.integer().unwrap();
                    Ok(Flow::Stop)
                },
            )?;
            Ok(count)
        })
        .unwrap()
}

#[test]
fn park_commits_before_exact_lineage_is_cancelled() {
    let (root, seeded) = seeded();
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let control = Control::default();
    let root_cancel = Cancellation::default();
    let child_cancel = Cancellation::default();
    let prestart_cancel = Cancellation::default();
    let other_cancel = Cancellation::default();
    let root_guard = control
        .register(
            text(&seeded, "root_run"),
            text(&seeded, "root_request"),
            root_cancel.clone(),
        )
        .unwrap();
    let child_guard = control
        .register(
            text(&seeded, "child_run"),
            text(&seeded, "child_request"),
            child_cancel.clone(),
        )
        .unwrap();
    // A request has one carrier run at a time (E-24): a second registration of the child's
    // request is refused while its run is live, so the pre-start run carries its own request in
    // the same stopped lineage (dispatched below the child, not yet durably started).
    let second = control
        .register("opr-native-second", text(&seeded, "child_request"), Cancellation::default())
        .err()
        .expect("a second carrier of one request is refused");
    assert!(second.contains("one carrier run at a time"), "{second}");
    let prestart_guard = control
        .register(
            "opr-native-prestart",
            text(&seeded, "pending_request"),
            prestart_cancel.clone(),
        )
        .unwrap();
    let other_guard = control
        .register(
            text(&seeded, "other_run"),
            text(&seeded, "other_request"),
            other_cancel.clone(),
        )
        .unwrap();
    let sequence = Arc::new(AtomicUsize::new(0));
    let ids = sequence.clone();
    let stopped = NativeOwnerStop {
        writer: writer.clone(),
        control: control.clone(),
        root: root.clone(),
        request: text(&seeded, "root_request"),
        at: 1_796_001_000.0,
        because: "Owner changed direction.".into(),
        new_id: Box::new(move |prefix| {
            format!(
                "{prefix}-native-owner-stop-{}",
                ids.fetch_add(1, Ordering::Relaxed) + 1
            )
        }),
    }
    .commit()
    .unwrap();

    assert_eq!(stopped.requests_held, 3);
    assert_eq!(stopped.evidence_error, None);
    assert_eq!(stopped.runs.len(), 3);
    let mut expected_runs = vec![
        text(&seeded, "child_run"),
        "opr-native-prestart".into(),
        text(&seeded, "root_run"),
    ];
    expected_runs.sort();
    assert_eq!(
        stopped
            .runs
            .iter()
            .map(|run| run.run.clone())
            .collect::<Vec<_>>(),
        expected_runs
    );
    assert!(
        stopped
            .runs
            .iter()
            .find(|run| run.run == "opr-native-prestart")
            .unwrap()
            .asked_act
            .is_none(),
        "a cancelled pre-start registration has no durable run to annotate"
    );
    assert_eq!(
        stopped
            .runs
            .iter()
            .filter(|run| run.asked_act.is_some())
            .count(),
        2
    );
    assert!(root_cancel.is_cancelled());
    assert!(child_cancel.is_cancelled());
    assert!(prestart_cancel.is_cancelled());
    assert!(!other_cancel.is_cancelled());
    assert_eq!(count(&writer, "work-parked"), 1);
    assert_eq!(count(&writer, "execution-stop-asked"), 2);
    let parked_id = stopped.parked.clone();
    let park = writer
        .run(move |tx| {
            let mut park = None;
            tx.query(
                "SELECT actor, caused_by, because, about, detail, seq FROM operational \
                 WHERE id = ?1 AND act = 'work-parked'",
                &[Param::Text(&parked_id)],
                &mut |row| {
                    park = Some((
                        row.value(0)?.text().map(str::to_owned),
                        row.value(1)?.text().map(str::to_owned),
                        row.value(2)?.text().map(str::to_owned),
                        row.value(3)?.text().map(str::to_owned),
                        row.value(4)?.text().map(str::to_owned),
                        row.value(5)?.integer(),
                    ));
                    Ok(Flow::Stop)
                },
            )?;
            Ok(park)
        })
        .unwrap()
        .unwrap();
    assert_eq!(park.0, Some(text(&seeded, "owner")));
    assert_eq!(park.1, Some(text(&seeded, "root_request")));
    assert_eq!(park.2.as_deref(), Some("Owner changed direction."));
    assert_eq!(
        serde_json::from_str::<Value>(park.3.as_deref().unwrap()).unwrap(),
        serde_json::json!([text(&seeded, "root_request")])
    );
    assert_eq!(
        serde_json::from_str::<Value>(park.4.as_deref().unwrap()).unwrap(),
        serde_json::json!({"stop": true})
    );
    let park_seq = park.5.unwrap();
    let first_asked = writer
        .run(move |tx| {
            let mut seq = None;
            tx.query(
                "SELECT MIN(seq) FROM operational WHERE act = 'execution-stop-asked'",
                &[],
                &mut |row| {
                    seq = row.value(0)?.integer();
                    Ok(Flow::Stop)
                },
            )?;
            Ok(seq)
        })
        .unwrap()
        .unwrap();
    assert!(
        park_seq < first_asked,
        "the authoritative park was written first"
    );

    let child = text(&seeded, "child_request");
    let policy_root = root.clone();
    let status = writer
        .run(move |tx| {
            NativeReleasePolicy::new(&policy_root, child)
                .unwrap()
                .status(tx)
        })
        .unwrap();
    assert_eq!(status, Some("owner-stopped-work"));

    let invalid = NativeOwnerStop {
        writer: writer.clone(),
        control: control.clone(),
        root: root.clone(),
        request: "opr-not-a-request".into(),
        at: 1_796_001_001.0,
        because: String::new(),
        new_id: Box::new(|_| "opr-unused-owner-stop".into()),
    }
    .commit()
    .unwrap_err();
    assert!(invalid.contains("not a recorded request"), "{invalid}");
    assert_eq!(count(&writer, "work-parked"), 1);
    assert!(!other_cancel.is_cancelled());

    let colliding_id = text(&seeded, "other_run");
    let mut first_id = true;
    let secondary_failure = NativeOwnerStop {
        writer: writer.clone(),
        control: control.clone(),
        root: root.clone(),
        request: text(&seeded, "other_request"),
        at: 1_796_001_002.0,
        because: "Stop the other line too.".into(),
        new_id: Box::new(move |_| {
            if first_id {
                first_id = false;
                "opr-secondary-park".into()
            } else {
                colliding_id.clone()
            }
        }),
    }
    .commit()
    .unwrap();
    assert!(other_cancel.is_cancelled());
    assert_eq!(secondary_failure.runs.len(), 1);
    assert!(secondary_failure.runs[0].asked_act.is_none());
    assert!(
        secondary_failure
            .evidence_error
            .as_deref()
            .is_some_and(|error| error.contains("is not fresh")),
        "{:?}",
        secondary_failure.evidence_error
    );
    assert_eq!(count(&writer, "work-parked"), 2);
    assert_eq!(count(&writer, "execution-stop-asked"), 2);

    drop(root_guard);
    drop(child_guard);
    drop(prestart_guard);
    drop(other_guard);
    drop(writer);
    task.join();
}

//! Durable startup recovery claims are bounded, transactional record facts; they start nothing.

use std::path::{Path, PathBuf};
use std::process::Command;

use mentis_record::pyjson::{Py, dict};
use mentis_record::write::{ActRecord, WriteError, Writer, WriterConfig};
use mentis_record::{Flow, Param};
use mentis_server::mars::recovery::{
    ATTEMPTS, EndRecovery, NOT_RECOVERED, RECOVERED, RecoveryClaim, START_LIMIT, WINDOW_SECONDS,
    pending,
};

const NOW: f64 = 1_796_002_000.0;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn brain() -> PathBuf {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("native-recovery-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let python = std::env::var_os("MENTIS_PARITY_PYTHON")
        .expect("MENTIS_PARITY_PYTHON names the corpus-creating oracle");
    let made = Command::new(python)
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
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
    root
}

fn delegation(id: &str, child: &str, at: f64) -> ActRecord {
    ActRecord {
        id: id.into(),
        at,
        actor: "ent-delegator".into(),
        act: "work-delegated".into(),
        conversation: Some("ent-conversation".into()),
        turn: Some("ent-delegation-turn".into()),
        execution: Some("execution-parent".into()),
        caused_by: Some("opr-parent".into()),
        about: Some(Py::List(vec![Py::str(child)])),
        detail: Some(dict([
            ("participant", Py::str("ent-helper")),
            ("work", Py::str("draw the chart")),
        ])),
        ..ActRecord::default()
    }
}

fn claim(id: &str, delegation: &str, child: &str, attempt: i64) -> ActRecord {
    ActRecord {
        id: id.into(),
        at: NOW,
        actor: "mentis".into(),
        act: RECOVERED.into(),
        conversation: Some("ent-conversation".into()),
        turn: Some("ent-delegation-turn".into()),
        caused_by: Some(child.into()),
        about: Some(Py::List(vec![Py::str(child), Py::str(delegation)])),
        detail: Some(dict([
            ("delegation", Py::str(delegation)),
            ("delegated_by", Py::str("ent-delegator")),
            ("parent", Py::str("opr-parent")),
            ("delegating_execution", Py::str("execution-parent")),
            ("attempt", Py::int(attempt)),
            ("pass", Py::str("startup-pass")),
        ])),
        ..ActRecord::default()
    }
}

fn resolution(id: &str, delegation: &str, child: &str) -> ActRecord {
    ActRecord {
        id: id.into(),
        at: NOW + 1.0,
        actor: "mentis".into(),
        act: NOT_RECOVERED.into(),
        conversation: Some("ent-conversation".into()),
        turn: Some("ent-delegation-turn".into()),
        caused_by: Some(child.into()),
        about: Some(Py::List(vec![Py::str(child), Py::str(delegation)])),
        detail: Some(dict([
            ("delegation", Py::str(delegation)),
            ("delegated_by", Py::str("ent-delegator")),
            ("parent", Py::str("opr-parent")),
            ("delegating_execution", Py::str("execution-parent")),
            ("reason", Py::str("attempts")),
            ("pass", Py::str("startup-pass")),
        ])),
        ..ActRecord::default()
    }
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
fn one_bounded_pass_claims_only_standing_delegations() {
    assert_eq!(WINDOW_SECONDS, 24 * 60 * 60);
    assert_eq!(START_LIMIT, 20);
    assert_eq!(ATTEMPTS, 2);
    let root = brain();
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    writer
        .append_act(delegation("opr-delegation", "opr-child", NOW - 10.0))
        .unwrap();
    writer
        .append_act(delegation(
            "opr-old-delegation",
            "opr-old-child",
            NOW - WINDOW_SECONDS as f64 - 1.0,
        ))
        .unwrap();
    writer
        .append_act(delegation(
            "opr-started-delegation",
            "opr-started-child",
            NOW - 5.0,
        ))
        .unwrap();
    writer
        .append_act(ActRecord {
            id: "opr-started-run".into(),
            at: NOW - 4.0,
            actor: "ent-helper".into(),
            act: "execution-started".into(),
            caused_by: Some("opr-started-child".into()),
            ..ActRecord::default()
        })
        .unwrap();

    let scan = pending(&writer, NOW).unwrap();
    assert_eq!(scan.len(), 1);
    assert_eq!(scan[0].dispatch.delegation, "opr-delegation");
    assert_eq!(scan[0].dispatch.child, "opr-child");
    assert_eq!(scan[0].dispatch.participant.as_deref(), Some("ent-helper"));
    assert_eq!(scan[0].attempts, 0);

    let refused = RecoveryClaim {
        writer: writer.clone(),
        delegation: "opr-delegation".into(),
        record: claim("opr-refused-claim", "opr-delegation", "opr-child", 1),
        check: Box::new(|_| {
            Err(WriteError::Refused {
                detail: "owner policy changed".into(),
            })
        }),
    }
    .commit()
    .unwrap_err();
    assert!(refused.contains("owner policy changed"), "{refused}");
    assert_eq!(count(&writer, RECOVERED), 0);

    for attempt in 1..=ATTEMPTS {
        let got = RecoveryClaim {
            writer: writer.clone(),
            delegation: "opr-delegation".into(),
            record: claim(
                &format!("opr-recovery-{attempt}"),
                "opr-delegation",
                "opr-child",
                attempt,
            ),
            check: Box::new(|_| Ok(())),
        }
        .commit()
        .unwrap();
        assert_eq!(got.attempt, attempt);
        assert_eq!(got.dispatch.child, "opr-child");
        assert_eq!(pending(&writer, NOW).unwrap()[0].attempts, attempt);
    }
    let exhausted = RecoveryClaim {
        writer: writer.clone(),
        delegation: "opr-delegation".into(),
        record: claim("opr-recovery-3", "opr-delegation", "opr-child", 3),
        check: Box::new(|_| Ok(())),
    }
    .commit()
    .unwrap_err();
    assert!(exhausted.contains("exhausted"), "{exhausted}");

    EndRecovery {
        writer: writer.clone(),
        delegation: "opr-delegation".into(),
        record: resolution("opr-recovery-ended", "opr-delegation", "opr-child"),
        check: Box::new(|_| Ok(())),
    }
    .commit()
    .unwrap();
    assert!(pending(&writer, NOW).unwrap().is_empty());
    assert_eq!(count(&writer, RECOVERED), ATTEMPTS);
    assert_eq!(count(&writer, NOT_RECOVERED), 1);
    assert!(
        EndRecovery {
            writer: writer.clone(),
            delegation: "opr-delegation".into(),
            record: resolution("opr-recovery-ended-twice", "opr-delegation", "opr-child"),
            check: Box::new(|_| Ok(())),
        }
        .commit()
        .unwrap_err()
        .contains("no longer pending")
    );

    drop(writer);
    task.join();
}

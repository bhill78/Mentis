//! Durable startup recovery claims are bounded, transactional record facts; they start nothing.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use mentis_record::pyjson::{Py, dict};
use mentis_record::write::{ActRecord, EntryRecord, WriteError, Writer, WriterConfig};
use mentis_record::{Flow, Param};
use mentis_server::mars::recovery::{
    ATTEMPTS, EndRecovery, NOT_RECOVERED, NativeRecoveryClaim, NativeRecoveryPolicy, RECOVERED,
    RecoveryClaim, START_LIMIT, WINDOW_SECONDS, pending, run_pass,
};

const NOW: f64 = 1_796_002_000.0;
static NEXT_BRAIN: AtomicU64 = AtomicU64::new(0);

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn brain() -> PathBuf {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "native-recovery-{}-{}",
        std::process::id(),
        NEXT_BRAIN.fetch_add(1, Ordering::Relaxed)
    ));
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
            ("persona", Py::str("chart specialist")),
            (
                "constraints",
                dict([
                    ("runtime", Py::str("codex")),
                    ("model", Py::str("gpt-5")),
                    ("effort", Py::str("high")),
                ]),
            ),
            (
                "requires",
                Py::List(vec![Py::str("read_artifact"), Py::str("respond")]),
            ),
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

fn turn(writer: &Writer, id: &str, words: &str) {
    let id = id.to_owned();
    let words = words.to_owned();
    writer
        .run(move |tx| {
            tx.append_entry(&EntryRecord {
                id,
                family: "entity".into(),
                def_name: Some("Turn".into()),
                def_version: Some(1),
                body: dict([(
                    "parts",
                    Py::List(vec![dict([
                        ("type", Py::str("text")),
                        ("text", Py::str(words)),
                    ])]),
                )]),
                attributed_to: "ent-owner".into(),
                written_by: None,
                recorded_at: NOW - 20.0,
                origin: None,
                link_from: None,
                link_to: None,
                link_relation: None,
                link_relation_version: None,
            })
        })
        .unwrap();
}

fn request(writer: &Writer, id: &str, turn: &str, carrier: &str, parent: Option<&str>) {
    writer
        .append_act(ActRecord {
            id: id.into(),
            at: NOW - 19.0,
            actor: "ent-owner".into(),
            act: "expectation-recorded".into(),
            conversation: Some("ent-conversation".into()),
            turn: Some(turn.into()),
            caused_by: parent.map(str::to_owned),
            about: Some(Py::List(vec![Py::str(carrier)])),
            detail: Some(dict([("expects", Py::str("result"))])),
            ..ActRecord::default()
        })
        .unwrap();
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

#[test]
fn recovery_policy_rechecks_owner_words_and_assignment_in_the_write() {
    let root = brain();
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    turn(&writer, "ent-delegation-turn", "draw the chart");
    request(
        &writer,
        "opr-parent",
        "ent-delegation-turn",
        "ent-delegator",
        None,
    );
    request(
        &writer,
        "opr-child",
        "ent-delegation-turn",
        "ent-helper",
        Some("opr-parent"),
    );
    writer
        .append_act(ActRecord {
            id: "opr-parent-start".into(),
            at: NOW - 18.0,
            actor: "ent-delegator".into(),
            act: "execution-started".into(),
            conversation: Some("ent-conversation".into()),
            turn: Some("ent-delegation-turn".into()),
            execution: Some("execution-parent".into()),
            caused_by: Some("opr-parent".into()),
            ..ActRecord::default()
        })
        .unwrap();
    writer
        .append_act(delegation("opr-policy-delegation", "opr-child", NOW - 10.0))
        .unwrap();
    let dispatch = pending(&writer, NOW).unwrap().remove(0).dispatch;

    let status = |writer: &Writer| {
        let policy = NativeRecoveryPolicy::from_dispatch(&root, &dispatch).unwrap();
        writer
            .run(move |tx| Ok(policy.status(tx)?.map(str::to_owned)))
            .unwrap()
    };
    assert_eq!(
        status(&writer),
        None,
        "the recorded delegation remains startable"
    );

    writer
        .append_act(ActRecord {
            id: "opr-follow-up".into(),
            at: NOW - 9.0,
            actor: "ent-owner".into(),
            act: "follow-up-attached".into(),
            conversation: Some("ent-conversation".into()),
            turn: Some("ent-delegation-turn".into()),
            caused_by: Some("opr-parent".into()),
            ..ActRecord::default()
        })
        .unwrap();
    assert_eq!(status(&writer).as_deref(), Some("owner-said-since"));
    writer
        .append_act(ActRecord {
            id: "opr-follow-up-shown".into(),
            at: NOW - 8.0,
            actor: "ent-delegator".into(),
            act: "follow-up-shown".into(),
            conversation: Some("ent-conversation".into()),
            turn: Some("ent-delegation-turn".into()),
            execution: Some("execution-parent".into()),
            caused_by: Some("opr-parent-start".into()),
            detail: Some(dict([(
                "follow_ups",
                Py::List(vec![Py::str("opr-follow-up")]),
            )])),
            ..ActRecord::default()
        })
        .unwrap();
    assert_eq!(
        status(&writer),
        None,
        "the exact delegating run was shown the follow-up"
    );

    for attempt in 1..=ATTEMPTS {
        let record = claim(
            &format!("opr-policy-attempt-{attempt}"),
            &dispatch.delegation,
            &dispatch.child,
            attempt,
        );
        if attempt == 1 {
            let prepared = NativeRecoveryClaim {
                writer: writer.clone(),
                root: root.clone(),
                delegation: dispatch.delegation.clone(),
                record,
            }
            .commit()
            .unwrap();
            assert_eq!(prepared.start.work, "draw the chart");
            assert_eq!(prepared.start.participant, "ent-helper");
            assert_eq!(prepared.start.expectation, "opr-child");
            assert_eq!(prepared.start.persona.as_deref(), Some("chart specialist"));
            assert_eq!(prepared.start.runtime.as_deref(), Some("codex"));
            assert_eq!(prepared.start.model.as_deref(), Some("gpt-5"));
            assert_eq!(prepared.start.effort.as_deref(), Some("high"));
            assert_eq!(prepared.start.requires, ["read_artifact", "respond"]);
            assert!(prepared.start.because.contains("opr-policy-attempt-1"));
        } else {
            RecoveryClaim {
                writer: writer.clone(),
                delegation: dispatch.delegation.clone(),
                record,
                check: Box::new(|_| Ok(())),
            }
            .commit()
            .unwrap();
        }
    }
    assert_eq!(status(&writer).as_deref(), Some("attempts"));
    EndRecovery {
        writer: writer.clone(),
        delegation: dispatch.delegation.clone(),
        record: resolution(
            "opr-policy-attempts-ended",
            &dispatch.delegation,
            &dispatch.child,
        ),
        check: NativeRecoveryPolicy::from_dispatch(&root, &dispatch)
            .unwrap()
            .end_check("attempts"),
    }
    .commit()
    .unwrap();

    writer
        .append_act(delegation(
            "opr-policy-delegation-two",
            "opr-child",
            NOW - 7.5,
        ))
        .unwrap();
    let dispatch = pending(&writer, NOW)
        .unwrap()
        .into_iter()
        .find(|pending| pending.dispatch.delegation == "opr-policy-delegation-two")
        .unwrap()
        .dispatch;

    writer
        .append_act(ActRecord {
            id: "opr-reassigned".into(),
            at: NOW - 7.0,
            actor: "ent-owner".into(),
            act: "expectation-assigned".into(),
            conversation: Some("ent-conversation".into()),
            turn: Some("ent-delegation-turn".into()),
            caused_by: Some("opr-child".into()),
            about: Some(Py::List(vec![Py::str("ent-other")])),
            ..ActRecord::default()
        })
        .unwrap();
    assert_eq!(status(&writer).as_deref(), Some("reassigned"));

    let refused = RecoveryClaim {
        writer: writer.clone(),
        delegation: dispatch.delegation.clone(),
        record: claim("opr-policy-claim", &dispatch.delegation, &dispatch.child, 1),
        check: NativeRecoveryPolicy::from_dispatch(&root, &dispatch)
            .unwrap()
            .claim_check(),
    }
    .commit()
    .unwrap_err();
    assert!(refused.contains("reassigned"), "{refused}");
    EndRecovery {
        writer: writer.clone(),
        delegation: dispatch.delegation.clone(),
        record: resolution("opr-policy-ended", &dispatch.delegation, &dispatch.child),
        check: NativeRecoveryPolicy::from_dispatch(&root, &dispatch)
            .unwrap()
            .end_check("reassigned"),
    }
    .commit()
    .unwrap();

    drop(writer);
    task.join();
}

#[test]
fn one_pass_hands_off_twenty_claims_and_resolves_the_rest() {
    let root = brain();
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    turn(&writer, "ent-delegation-turn", "draw the chart");
    request(
        &writer,
        "opr-parent",
        "ent-delegation-turn",
        "ent-delegator",
        None,
    );
    for n in 0..=START_LIMIT {
        let child = format!("opr-child-{n}");
        request(
            &writer,
            &child,
            "ent-delegation-turn",
            "ent-helper",
            Some("opr-parent"),
        );
        writer
            .append_act(delegation(
                &format!("opr-delegation-{n}"),
                &child,
                NOW - 100.0 + n as f64,
            ))
            .unwrap();
    }
    let mut next = 0;
    let mut new_id = |_: &str| {
        next += 1;
        format!("opr-pass-act-{next}")
    };
    let mut handed = 0;
    let mut start = |prepared: mentis_server::mars::recovery::PreparedRecovery| {
        handed += 1;
        assert_eq!(prepared.start.work, "draw the chart");
        if handed == 1 {
            panic!("injected starter panic");
        } else if handed == 2 {
            Err("injected starter failure".into())
        } else {
            Ok(())
        }
    };
    let result = run_pass(&writer, &root, NOW, "startup-pass", &mut new_id, &mut start).unwrap();
    assert_eq!(handed, START_LIMIT);
    assert_eq!(result.recovered.len(), START_LIMIT);
    assert_eq!(result.not_recovered.len(), 1);
    assert_eq!(result.not_recovered[0].reason.as_deref(), Some("limit"));
    assert_eq!(result.errors.len(), 2, "starter failures were retained");
    assert!(result.errors.iter().any(|error| error.contains("panicked")));
    assert!(
        result
            .errors
            .iter()
            .any(|error| error.contains("injected starter failure"))
    );
    assert_eq!(count(&writer, RECOVERED), START_LIMIT as i64);
    assert_eq!(count(&writer, NOT_RECOVERED), 1);

    drop(writer);
    task.join();
}

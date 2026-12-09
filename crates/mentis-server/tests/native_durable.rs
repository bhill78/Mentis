//! Transaction evidence for the native M4 writer/transport seam. The disposable Brain proves the
//! ordering which mocks cannot: policy check + start share one transaction, and live follows rows.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use mentis_ops::overlay::ActiveExecution;
use mentis_record::pyjson::Py;
use mentis_record::write::{ActRecord, WriteError, Writer, WriterConfig};
use mentis_record::{Flow, Param};
use mentis_server::front::native_grants::{self, NativeGrants, Scope};
use mentis_server::mars::authority;
use mentis_server::mars::durable::DurableStart;
use mentis_server::mars::failure::{self, BeforeStartFailure, FailureIdentity};
use mentis_server::mars::policy::NativeStartPolicy;
use mentis_server::mars::runs::Runs;
use mentis_server::mars::start::{self, StartContext, StartDecision, StartIdentity};
use mentis_server::mars::{
    DeliveryEvidence, DeliveryState, PermissionDecision, Placement, PromptSpec,
};
use serde_json::Value;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn brain() -> PathBuf {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("native-durable-{}", std::process::id()));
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

fn details(names: &[&str]) -> Py {
    Py::Dict(
        names
            .iter()
            .map(|name| ((*name).into(), Py::None))
            .collect(),
    )
}

fn end_detail() -> Py {
    details(&[
        "requested_model",
        "requested_effort",
        "reasoning_items",
        "tool_calls",
        "tool_calls_observable",
        "timing",
        "observed_model",
        "observed_model_how",
        "observed_model_why_not",
        "observed_effort",
        "observed_effort_why_not",
        "session_ref",
        "observed_provider",
        "observed_provider_how",
        "reply_turn",
        "response_owner",
        "collected_text",
    ])
}

fn active(instance: &str, expectation: &str) -> ActiveExecution {
    ActiveExecution {
        reference: instance.into(),
        participant: "ent-participant".into(),
        conversation: Some("ent-conversation".into()),
        runtime: Some("codex".into()),
        persona: None,
        for_expectation: Some(expectation.into()),
    }
}

fn start(writer: &Writer, root: &Path, run: &str, instance: &str, expectation: &str) -> ActRecord {
    start::record(
        StartIdentity {
            id: run.into(),
            at: 1_796_000_100.0,
            participant: "ent-participant".into(),
            conversation: "ent-conversation".into(),
            turn: "ent-request-turn".into(),
            request: expectation.into(),
            execution: instance.into(),
            runtime: "codex".into(),
            because: "this work was dispatched here".into(),
        },
        StartDecision {
            authority: authority::read(writer, root, expectation).unwrap(),
            reused: false,
            continuity: Vec::new(),
            requested_runtime: None,
            requested_model: None,
            selected_model: None,
            requested_effort: None,
            selected_effort: None,
            effective_model: None,
            provider: None,
            runtime_chosen_by_caller: false,
            runtime_source: Some("auto".into()),
            runtime_binding: None,
            model_chosen_by_caller: false,
            selection_inputs: Py::Dict(Vec::new()),
            selection_because: "test selection".into(),
        },
        StartContext::default(),
    )
    .unwrap()
}

fn prompt_spec() -> PromptSpec {
    PromptSpec {
        prompt: "do the work".into(),
        reservation: None,
        turn_timeout: None,
        permission: Box::new(|_| PermissionDecision {
            result: Value::Null,
            reason: "test".into(),
        }),
        on_update: Box::new(|_| {}),
        gate: None,
        on_delivery: Box::new(|_| {}),
    }
}

fn count(writer: &Writer, act: &str) -> i64 {
    let act = act.to_owned();
    writer
        .run(move |tx| {
            let mut found = 0;
            tx.query(
                "SELECT COUNT(*) FROM operational WHERE act = ?1",
                &[Param::Text(&act)],
                &mut |row| {
                    found = row.value(0)?.integer().unwrap();
                    Ok(Flow::Stop)
                },
            )?;
            Ok(found)
        })
        .unwrap()
}

fn expectation(writer: &Writer, id: &str, turn: &str) {
    writer
        .append_act(ActRecord {
            id: id.into(),
            at: 1_796_000_090.0,
            actor: "ent-owner".into(),
            act: "expectation-recorded".into(),
            conversation: Some("ent-conversation".into()),
            turn: Some(turn.into()),
            detail: Some(Py::Dict(vec![("expects".into(), Py::str("result"))])),
            ..ActRecord::default()
        })
        .unwrap();
}

#[test]
fn durable_gate_orders_transaction_transport_and_live_projection() {
    let root = brain();
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let runs = Arc::new(Runs::new());
    let checked = Arc::new(AtomicBool::new(false));
    let checked_in_gate = Arc::clone(&checked);
    let run = "opr-native-start";
    let instance = "exe-native";
    expectation(&writer, "opr-work", "ent-request-turn");
    let start_record = start(&writer, &root, run, instance, "opr-work");
    let policy = NativeStartPolicy::from_start(&root, &start_record).unwrap();
    let grants = NativeGrants::default();
    let prepared = grants
        .prepare(
            native_grants::from_start(
                &root.to_string_lossy(),
                &start_record,
                Scope::Recorded,
                Vec::new(),
            )
            .unwrap(),
        )
        .unwrap();
    let grant_key = prepared.key().to_owned();

    let durable = DurableStart {
        writer: writer.clone(),
        runs: Arc::clone(&runs),
        record: start_record,
        active: active(instance, "opr-work"),
        placement: Placement {
            node: "local".into(),
            runtime: "codex".into(),
            generation: 1,
        },
        check: Box::new(move |tx| {
            policy.admit(tx)?;
            let mut rows = 0;
            tx.query(
                "SELECT COUNT(*) FROM operational WHERE id = 'opr-native-start'",
                &[],
                &mut |row| {
                    rows = row.value(0)?.integer().unwrap();
                    Ok(Flow::Stop)
                },
            )?;
            if rows != 0 {
                return Err(WriteError::Refused {
                    detail: "start was visible before its transactional check".into(),
                });
            }
            checked_in_gate.store(true, Ordering::SeqCst);
            Ok(())
        }),
        after_start: None,
        on_refusal: None,
        grant: Some(prepared),
    };
    let (mut prompt, receipt) = durable.prepare(prompt_spec()).unwrap();
    assert!(grants.serve(&grant_key).is_none());
    assert!(runs.observed().1.get(run).is_none());
    prompt.gate.take().unwrap()().unwrap();
    assert!(grants.serve(&grant_key).is_some());
    assert!(checked.load(Ordering::SeqCst));
    assert_eq!(count(&writer, "execution-started"), 1);
    assert!(receipt.started().is_some());
    let before_send = runs.observed();
    assert!(before_send.0.iter().any(|row| row.reference == instance));
    assert_eq!(before_send.1.get(run).unwrap().performing_since, None);

    (prompt.on_delivery)(&DeliveryEvidence {
        state: DeliveryState::Sent,
        reservation: None,
        detail: None,
        acknowledged: false,
        sent_at: Some(1_796_000_100.5),
        acknowledged_at: None,
        acknowledged_by: None,
    });
    assert!(
        runs.observed()
            .1
            .get(run)
            .unwrap()
            .performing_since
            .is_some()
    );

    let ended = receipt
        .finish(ActRecord {
            id: "opr-native-end".into(),
            at: 1_796_000_101.0,
            actor: "ent-participant".into(),
            act: "result-returned".into(),
            conversation: Some("ent-conversation".into()),
            turn: Some("ent-reply-turn".into()),
            execution: Some(instance.into()),
            runtime: Some("codex".into()),
            caused_by: Some(run.into()),
            detail: Some(end_detail()),
            ..ActRecord::default()
        })
        .unwrap();
    assert!(grants.serve(&grant_key).is_none());
    assert!(ended.live_error.is_none());
    assert_eq!(count(&writer, "result-returned"), 1);
    let after_end = runs.observed();
    assert!(after_end.0.iter().all(|row| row.reference != instance));
    assert_eq!(
        after_end.1.get(run).unwrap().ended_at,
        Some(1_796_000_101.0)
    );

    writer
        .append_act(ActRecord {
            id: "opr-work-parked".into(),
            at: 1_796_000_102.0,
            actor: "ent-owner".into(),
            act: "work-parked".into(),
            caused_by: Some("opr-work".into()),
            because: Some("stop here".into()),
            ..ActRecord::default()
        })
        .unwrap();
    let refused_start = start(
        &writer,
        &root,
        "opr-refused-start",
        "exe-refused",
        "opr-work",
    );
    let refused_policy = NativeStartPolicy::from_start(&root, &refused_start).unwrap();
    let refused = DurableStart {
        writer: writer.clone(),
        runs: Arc::clone(&runs),
        record: refused_start,
        active: active("exe-refused", "opr-work"),
        placement: Placement {
            node: "local".into(),
            runtime: "codex".into(),
            generation: 1,
        },
        check: refused_policy.check(),
        after_start: None,
        on_refusal: None,
        grant: None,
    };
    let (mut prompt, refused_receipt) = refused.prepare(prompt_spec()).unwrap();
    assert!(
        prompt.gate.take().unwrap()()
            .unwrap_err()
            .contains("owner stopped")
    );
    assert!(refused_receipt.started().is_none());
    assert!(runs.observed().1.get("opr-refused-start").is_none());
    assert_eq!(count(&writer, "execution-started"), 1);

    expectation(&writer, "opr-withdrawn", "ent-request-turn");
    writer
        .append_act(ActRecord {
            id: "opr-withdrawal".into(),
            at: 1_796_000_103.0,
            actor: "ent-owner".into(),
            act: "expectation-met".into(),
            caused_by: Some("opr-withdrawn".into()),
            detail: Some(Py::Dict(vec![("withdrawn".into(), Py::Bool(true))])),
            ..ActRecord::default()
        })
        .unwrap();
    let withdrawn = start(
        &writer,
        &root,
        "opr-withdrawn-start",
        "exe-withdrawn",
        "opr-withdrawn",
    );
    let policy = NativeStartPolicy::from_start(&root, &withdrawn).unwrap();
    let error = writer.run(move |tx| policy.admit(tx)).unwrap_err();
    assert!(error.to_string().contains("withdrawn"), "{error}");

    expectation(&writer, "opr-authority", "ent-request-turn");
    let changed = start(
        &writer,
        &root,
        "opr-authority-start",
        "exe-authority",
        "opr-authority",
    );
    writer
        .append_act(ActRecord {
            id: "opr-authority-grant".into(),
            at: 1_796_000_104.0,
            actor: "ent-owner".into(),
            act: "authority-granted".into(),
            caused_by: Some("opr-authority".into()),
            detail: Some(Py::Dict(vec![
                ("operations".into(), Py::List(vec![Py::str("coordinate")])),
                ("source".into(), Py::str("explicit")),
            ])),
            ..ActRecord::default()
        })
        .unwrap();
    let policy = NativeStartPolicy::from_start(&root, &changed).unwrap();
    let error = writer.run(move |tx| policy.admit(tx)).unwrap_err();
    assert!(error.to_string().contains("authority changed"), "{error}");
    let failed = failure::record(
        FailureIdentity {
            id: "opr-before-start-failed".into(),
            at: 1_796_000_104.5,
            participant: "ent-participant".into(),
            conversation: "ent-conversation".into(),
            turn: "ent-request-turn".into(),
            request: "opr-authority".into(),
        },
        "workflow-authority",
        "AuthorityChanged: authority changed before start",
        Py::Dict(vec![("runtime".into(), Py::str("codex"))]),
        None,
        "native policy refusal",
    )
    .unwrap();
    BeforeStartFailure::new(writer.clone(), "opr-authority", failed.clone())
        .commit()
        .unwrap();
    let duplicate = BeforeStartFailure::new(writer.clone(), "opr-authority", failed)
        .commit()
        .unwrap_err();
    assert!(duplicate.contains("not fresh"), "{duplicate}");
    assert_eq!(count(&writer, "delivery-failed"), 1);

    // An accepted ordinary hand-off can fail before selection has made a start record. That
    // failure must close the durable request; a log line alone leaves Work "Not started" forever.
    expectation(&writer, "opr-handoff-gap", "ent-request-turn");
    let recorded = failure::unstarted_dispatch(
        &writer, &root, "opr-handoff-gap", "catalogue",
        "runtime catalogue did not answer within the dispatch bound",
        "opr-handoff-gap-failed".into(), 1_796_000_104.75, 1_796_000_104.7,
    ).unwrap();
    assert!(recorded.is_some(), "the accepted hand-off gets a durable end");
    assert_eq!(count(&writer, "delivery-failed"), 2);
    assert!(failure::unstarted_dispatch(
        &writer, &root, "opr-handoff-gap", "catalogue",
        "runtime catalogue did not answer within the dispatch bound",
        "opr-handoff-gap-duplicate".into(), 1_796_000_104.76, 1_796_000_104.7,
    ).unwrap().is_none(), "one attempt cannot add a second end");
    // CR-5: a RETRY -- a later hand-off attempt of the same request -- that fails (here its
    // routing could not be read) is its own recorded, retryable outcome: the earlier attempt's
    // failure does not answer for it. And that attempt, too, is recorded once.
    let retried = failure::unstarted_dispatch(
        &writer, &root, "opr-handoff-gap", "dispatch-pre-start",
        "the Workflow routing body could not be read",
        "opr-handoff-gap-retry".into(), 1_796_000_104.9, 1_796_000_104.8,
    ).unwrap();
    assert!(retried.is_some(), "the retry's failure is recorded");
    assert_eq!(count(&writer, "delivery-failed"), 3);
    assert!(failure::unstarted_dispatch(
        &writer, &root, "opr-handoff-gap", "dispatch-pre-start",
        "the Workflow routing body could not be read",
        "opr-handoff-gap-retry-again".into(), 1_796_000_104.95, 1_796_000_104.8,
    ).unwrap().is_none(), "the retry is recorded once");
    // A retry after an earlier attempt STARTED is recorded too; one whose own production path
    // already recorded its start or refusal is not.
    expectation(&writer, "opr-started-then-gap", "ent-request-turn");
    writer
        .append_act(start(
            &writer,
            &root,
            "opr-started-then-gap-start",
            "exe-started-then-gap",
            "opr-started-then-gap",
        ))
        .unwrap();
    let started_at = 1_796_000_100.0;
    assert!(failure::unstarted_dispatch(
        &writer, &root, "opr-started-then-gap", "dispatch-pre-start",
        "the Workflow routing body could not be read",
        "opr-started-then-gap-failed".into(), 1_796_000_106.0, started_at + 5.5,
    ).unwrap().is_some(), "an earlier attempt's start does not answer for a later attempt");
    assert!(failure::unstarted_dispatch(
        &writer, &root, "opr-started-then-gap", "dispatch-pre-start",
        "the same attempt",
        "opr-started-then-gap-dup".into(), 1_796_000_106.1, started_at + 5.5,
    ).unwrap().is_none());
    assert_eq!(count(&writer, "delivery-failed"), 4);

    expectation(&writer, "opr-routed", "ent-request-turn");
    writer
        .append_act(ActRecord {
            id: "opr-route".into(),
            at: 1_796_000_105.0,
            actor: "ent-owner".into(),
            act: "agent-request-routed".into(),
            conversation: Some("ent-conversation".into()),
            turn: Some("ent-request-turn".into()),
            detail: Some(Py::Dict(Vec::new())),
            ..ActRecord::default()
        })
        .unwrap();
    let routed = start(
        &writer,
        &root,
        "opr-routed-start",
        "exe-routed",
        "opr-routed",
    );
    let policy = NativeStartPolicy::from_start(&root, &routed).unwrap();
    let error = writer.run(move |tx| policy.admit(tx)).unwrap_err();
    assert!(error.to_string().contains("managed-context"), "{error}");
    // The one admitted start, and the earlier attempt's start written for CR-5 above.
    assert_eq!(count(&writer, "execution-started"), 2);

    drop(refused_receipt);
    drop(prompt);
    drop(ended);
    drop(writer);
    task.join();
}

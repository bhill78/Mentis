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
use mentis_server::mars::durable::DurableStart;
use mentis_server::mars::runs::Runs;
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

fn start_detail(instance: &str) -> Py {
    let mut detail = match details(&[
        "instance",
        "authority",
        "reused",
        "continuity",
        "requested_runtime",
        "requested_model",
        "selected_model",
        "requested_effort",
        "selected_effort",
        "effective_model",
        "provider",
        "runtime_chosen_by_caller",
        "runtime_source",
        "runtime_binding",
        "model_chosen_by_caller",
        "selected_runtime",
        "selection_inputs",
        "selection_because",
    ]) {
        Py::Dict(detail) => detail,
        _ => unreachable!(),
    };
    for (key, value) in &mut detail {
        match key.as_str() {
            "instance" => *value = Py::str(instance),
            "selected_runtime" => *value = Py::str("codex"),
            _ => {}
        }
    }
    Py::Dict(detail)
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

fn active(instance: &str) -> ActiveExecution {
    ActiveExecution {
        reference: instance.into(),
        participant: "ent-participant".into(),
        conversation: Some("ent-conversation".into()),
        runtime: Some("codex".into()),
        persona: None,
        for_expectation: Some("opr-work".into()),
    }
}

fn start(run: &str, instance: &str) -> ActRecord {
    ActRecord {
        id: run.into(),
        at: 1_796_000_100.0,
        actor: "ent-participant".into(),
        act: "execution-started".into(),
        conversation: Some("ent-conversation".into()),
        turn: Some("ent-request-turn".into()),
        execution: Some(instance.into()),
        runtime: Some("codex".into()),
        caused_by: Some("opr-work".into()),
        detail: Some(start_detail(instance)),
        ..ActRecord::default()
    }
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

#[test]
fn durable_gate_orders_transaction_transport_and_live_projection() {
    let root = brain();
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let runs = Arc::new(Runs::new());
    let checked = Arc::new(AtomicBool::new(false));
    let checked_in_gate = Arc::clone(&checked);
    let run = "opr-native-start";
    let instance = "exe-native";

    let durable = DurableStart {
        writer: writer.clone(),
        runs: Arc::clone(&runs),
        record: start(run, instance),
        active: active(instance),
        placement: Placement {
            node: "local".into(),
            runtime: "codex".into(),
            generation: 1,
        },
        check: Box::new(move |tx| {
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
    };
    let (mut prompt, receipt) = durable.prepare(prompt_spec()).unwrap();
    assert!(runs.observed().1.get(run).is_none());
    prompt.gate.take().unwrap()().unwrap();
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
    assert!(ended.live_error.is_none());
    assert_eq!(count(&writer, "result-returned"), 1);
    let after_end = runs.observed();
    assert!(after_end.0.iter().all(|row| row.reference != instance));
    assert_eq!(
        after_end.1.get(run).unwrap().ended_at,
        Some(1_796_000_101.0)
    );

    let refused = DurableStart {
        writer: writer.clone(),
        runs: Arc::clone(&runs),
        record: start("opr-refused-start", "exe-refused"),
        active: active("exe-refused"),
        placement: Placement {
            node: "local".into(),
            runtime: "codex".into(),
            generation: 1,
        },
        check: Box::new(|_| {
            Err(WriteError::Refused {
                detail: "authority changed".into(),
            })
        }),
    };
    let (mut prompt, refused_receipt) = refused.prepare(prompt_spec()).unwrap();
    assert!(
        prompt.gate.take().unwrap()()
            .unwrap_err()
            .contains("authority changed")
    );
    assert!(refused_receipt.started().is_none());
    assert!(runs.observed().1.get("opr-refused-start").is_none());
    assert_eq!(count(&writer, "execution-started"), 1);

    drop(refused_receipt);
    drop(prompt);
    drop(ended);
    drop(writer);
    task.join();
}

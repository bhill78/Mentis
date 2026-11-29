//! Durable permission-answer evidence for M4's native callback boundary.

use std::path::{Path, PathBuf};
use std::process::Command;

use mentis_record::Flow;
use mentis_record::pyjson::Py;
use mentis_record::write::{ActRecord, Writer, WriterConfig};
use mentis_server::mars::permissions::{NativeAudit, OperationEvidence, RunIdentity};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn brain() -> PathBuf {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("native-permissions-{}", std::process::id()));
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

fn run() -> RunIdentity {
    RunIdentity {
        run: "opr-native-run".into(),
        at: 1_796_100_000.0,
        actor: "ent-agent".into(),
        conversation: "ent-conversation".into(),
        turn: "ent-turn".into(),
        execution: "exe-native".into(),
        runtime: "claude".into(),
    }
}

fn operation() -> OperationEvidence {
    OperationEvidence {
        summary: "clone https://user:secret@host/repo".into(),
        category: "network".into(),
        tool: "shell:git".into(),
        tool_label: "git".into(),
        within: false,
        outside: vec!["network access is outside the task".into()],
        resources: vec!["https://host/repo".into()],
        command: Some("GH_TOKEN=secret git clone https://host/repo".into()),
        cwd: Some("C:\\repo".into()),
    }
}

#[test]
fn callback_answer_returns_only_after_its_redacted_audit_commits() {
    let root = brain();
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let run = run();
    writer
        .append_act(ActRecord {
            id: run.run.clone(),
            at: run.at,
            actor: run.actor.clone(),
            act: "execution-started".into(),
            conversation: Some(run.conversation.clone()),
            turn: Some(run.turn.clone()),
            execution: Some(run.execution.clone()),
            runtime: Some(run.runtime.clone()),
            caused_by: Some("opr-request".into()),
            ..ActRecord::default()
        })
        .unwrap();

    let audit = NativeAudit::new(writer.clone());
    let appended = audit
        .record(
            "opr-permission-answer",
            run.at + 1.0,
            &run,
            &operation(),
            "refused",
            "owner",
            Some("opr-permission-form"),
        )
        .unwrap();
    assert_eq!(appended.id, "opr-permission-answer");

    let detail = writer
        .run(|tx| {
            let mut found = None;
            tx.query(
                "SELECT detail FROM operational WHERE id = 'opr-permission-answer' AND act = 'operation-answered' LIMIT 1",
                &[],
                &mut |row| {
                    found = row.value(0)?.text().and_then(mentis_record::pyjson::loads);
                    Ok(Flow::Stop)
                },
            )?;
            Ok(found)
        })
        .unwrap()
        .expect("the synchronous return already made the answer readable");
    assert_eq!(detail.get("redacted"), Some(&Py::Bool(true)));
    assert_eq!(detail.get("answer").and_then(Py::as_str), Some("refused"));
    let serialized = detail.dumps();
    assert!(!serialized.contains("secret"), "{serialized}");

    // A duplicate cannot be reported as flushed: the record rejects it and the callback owner
    // receives the error instead of sending a second answer to MARS.
    assert!(
        audit
            .record(
                "opr-permission-answer",
                run.at + 2.0,
                &run,
                &operation(),
                "allowed",
                "all",
                None,
            )
            .unwrap_err()
            .contains("not committed")
    );
    let mut wrong_run = run.clone();
    wrong_run.execution = "exe-other".into();
    assert!(
        audit
            .record(
                "opr-wrong-run-answer",
                run.at + 3.0,
                &wrong_run,
                &operation(),
                "refused",
                "deny",
                None,
            )
            .unwrap_err()
            .contains("exact committed run")
    );

    drop(audit);
    drop(writer);
    drop(task);
    let _ = std::fs::remove_dir_all(root);
}

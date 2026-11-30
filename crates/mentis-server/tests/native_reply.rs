//! The M4 fallback answer is one record transaction: Turn, both links, and its `turn-said` fact.

use std::path::{Path, PathBuf};
use std::process::Command;

use mentis_record::write::{ActRecord, Writer, WriterConfig};
use mentis_record::{Flow, Param};
use mentis_server::mars::reply::{NativeReply, ReplyIds};
use serde_json::Value;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn dist() -> PathBuf {
    PathBuf::from(std::env::var_os("MENTIS_R1_FIXTURES").expect("MENTIS_R1_FIXTURES"))
        .join("py-b8e324c")
        .join("apps")
        .join("fluid-web")
        .join("dist")
}

fn python() -> Command {
    let executable =
        std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON names the oracle");
    let mut command = Command::new(executable);
    command
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .env("MENTIS_FLUID_DIST", dist());
    command
}

fn seeded() -> (PathBuf, Value) {
    let root =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("native-reply-{}", std::process::id()));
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
    let script = repo_root().join("crates/mentis-server/tests/support/turns_side.py");
    let seeded = python()
        .arg(script)
        .args(["seed", root.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        seeded.status.success(),
        "{}",
        String::from_utf8_lossy(&seeded.stderr)
    );
    (root, serde_json::from_slice(&seeded.stdout).unwrap())
}

fn text(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap().to_owned()
}

fn start(ids: &Value) -> ActRecord {
    let run = &ids["runs"]["r1"];
    ActRecord {
        id: text(run, "run"),
        actor: text(ids, "coach"),
        act: "execution-started".into(),
        conversation: Some(text(ids, "c1")),
        turn: Some(text(run, "turn")),
        execution: Some(text(run, "exe")),
        runtime: Some("claude".into()),
        caused_by: Some(text(run, "exp")),
        ..ActRecord::default()
    }
}

fn ids(suffix: &str) -> ReplyIds {
    ReplyIds {
        turn: format!("ent-native-turn-{suffix}"),
        in_conversation: format!("ent-native-conversation-{suffix}"),
        replies_to: format!("ent-native-reply-{suffix}"),
        said: format!("opr-native-said-{suffix}"),
    }
}

fn counts(writer: &Writer) -> (i64, i64) {
    writer
        .run(|tx| {
            let mut counts = (0, 0);
            tx.query("SELECT COUNT(*) FROM entry", &[], &mut |row| {
                counts.0 = row.value(0)?.integer().unwrap();
                Ok(Flow::Stop)
            })?;
            tx.query("SELECT COUNT(*) FROM operational", &[], &mut |row| {
                counts.1 = row.value(0)?.integer().unwrap();
                Ok(Flow::Stop)
            })?;
            Ok(counts)
        })
        .unwrap()
}

#[test]
fn fallback_reply_commits_once_as_one_plain_answer() {
    let (root, seeded) = seeded();
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let before = counts(&writer);
    let start = start(&seeded);
    let mut colliding_ids = ids("collision");
    colliding_ids.turn = start.turn.clone().unwrap();
    let collision = NativeReply {
        writer: writer.clone(),
        start: start.clone(),
        ids: colliding_ids,
        at: 1_796_000_499.0,
        text: "Must not reuse a record id.".into(),
        written_by: "codex/session-native".into(),
        appended: None,
    }
    .commit()
    .unwrap_err();
    assert!(collision.contains("is not fresh"), "{collision}");
    assert_eq!(counts(&writer), before, "an id collision wrote nothing");

    let reply_ids = ids("one");
    let posted = NativeReply {
        writer: writer.clone(),
        start: start.clone(),
        ids: reply_ids.clone(),
        at: 1_796_000_500.25,
        text: "The native answer.".into(),
        written_by: "codex/session-native".into(),
        appended: None,
    }
    .commit()
    .unwrap();
    assert_eq!(posted.turn, reply_ids.turn);
    assert_eq!(posted.said, reply_ids.said);
    assert_eq!(counts(&writer), (before.0 + 3, before.1 + 1));

    let expected_request = start.caused_by.clone().unwrap();
    let expected_request_turn = start.turn.clone().unwrap();
    let expected_run = start.id.clone();
    let expected_actor = start.actor.clone();
    let expected_conversation = start.conversation.clone().unwrap();
    let expected_reply_to = start.turn.clone().unwrap();
    let expected_turn = posted.turn.clone();
    let queried_turn = expected_turn.clone();
    let expected_in_conversation = reply_ids.in_conversation.clone();
    let expected_replies_to = reply_ids.replies_to.clone();
    let expected_said = posted.said.clone();
    let (turn, links, said) = writer
        .run(move |tx| {
            let mut turn = None;
            tx.query(
                "SELECT body, attributed_to, written_by FROM entry WHERE id = ?1",
                &[Param::Text(&queried_turn)],
                &mut |row| {
                    turn = Some((
                        row.value(0)?.text().map(str::to_owned),
                        row.value(1)?.text().map(str::to_owned),
                        row.value(2)?.text().map(str::to_owned),
                    ));
                    Ok(Flow::Stop)
                },
            )?;
            let mut links = Vec::new();
            tx.query(
                "SELECT id, link_from, link_to, link_relation FROM entry \
                 WHERE id IN (?1, ?2) ORDER BY id",
                &[
                    Param::Text(&expected_in_conversation),
                    Param::Text(&expected_replies_to),
                ],
                &mut |row| {
                    links.push((
                        row.value(0)?.text().map(str::to_owned),
                        row.value(1)?.text().map(str::to_owned),
                        row.value(2)?.text().map(str::to_owned),
                        row.value(3)?.text().map(str::to_owned),
                    ));
                    Ok(Flow::Continue)
                },
            )?;
            let mut said = None;
            tx.query(
                "SELECT runtime, caused_by, turn, detail FROM operational WHERE id = ?1",
                &[Param::Text(&expected_said)],
                &mut |row| {
                    said = Some((
                        row.value(0)?.text().map(str::to_owned),
                        row.value(1)?.text().map(str::to_owned),
                        row.value(2)?.text().map(str::to_owned),
                        row.value(3)?.text().map(str::to_owned),
                    ));
                    Ok(Flow::Stop)
                },
            )?;
            Ok((turn, links, said))
        })
        .unwrap();
    let turn = turn.unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(turn.0.as_deref().unwrap()).unwrap(),
        serde_json::json!({
            "parts": [{"type": "text", "text": "The native answer."}],
            "addressed_to": [],
        })
    );
    assert_eq!(turn.1, Some(expected_actor));
    assert_eq!(turn.2.as_deref(), Some("codex/session-native"));
    assert_eq!(
        links,
        vec![
            (
                Some(reply_ids.in_conversation),
                Some(posted.turn.clone()),
                Some(expected_conversation),
                Some("in-conversation".into()),
            ),
            (
                Some(reply_ids.replies_to),
                Some(posted.turn.clone()),
                Some(expected_reply_to),
                Some("replies-to".into()),
            ),
        ]
    );
    let said = said.unwrap();
    assert_eq!(
        said.0, None,
        "turn-said does not manufacture a runtime badge"
    );
    assert_eq!(said.1, Some(expected_request.clone()));
    assert_eq!(said.2, Some(expected_turn));
    assert_eq!(
        serde_json::from_str::<Value>(said.3.as_deref().unwrap()).unwrap(),
        serde_json::json!({
            "run": expected_run,
            "answers_request": expected_request,
            "answers_turn": expected_request_turn,
        })
    );

    let after = counts(&writer);
    let duplicate = NativeReply {
        writer: writer.clone(),
        start: start.clone(),
        ids: ids("duplicate"),
        at: 1_796_000_501.0,
        text: "Must not be posted.".into(),
        written_by: "codex/session-native".into(),
        appended: None,
    }
    .commit()
    .unwrap_err();
    assert!(duplicate.contains("already answered"), "{duplicate}");
    assert_eq!(counts(&writer), after, "a refused duplicate wrote nothing");

    let mut resumed_start = start.clone();
    resumed_start.id = "opr-native-resumed-start".into();
    resumed_start.at = 1_796_000_501.5;
    let recorded_resumed_start = resumed_start.clone();
    writer
        .run(move |tx| {
            tx.append_act(&recorded_resumed_start)?;
            Ok(())
        })
        .unwrap();
    let before_resumed_reply = counts(&writer);
    let resumed = NativeReply {
        writer: writer.clone(),
        start: resumed_start.clone(),
        ids: ids("resumed"),
        at: 1_796_000_501.75,
        text: "This later run owns a new answer.".into(),
        written_by: "codex/session-native".into(),
        appended: None,
    }
    .commit()
    .unwrap();
    assert_eq!(resumed.turn, "ent-native-turn-resumed");
    assert_eq!(
        counts(&writer),
        (before_resumed_reply.0 + 3, before_resumed_reply.1 + 1),
        "an earlier run on the reused execution does not silence this run"
    );
    let after_resumed = counts(&writer);
    let resumed_duplicate = NativeReply {
        writer: writer.clone(),
        start: resumed_start,
        ids: ids("resumed-duplicate"),
        at: 1_796_000_501.8,
        text: "This exact run must not answer twice.".into(),
        written_by: "codex/session-native".into(),
        appended: None,
    }
    .commit()
    .unwrap_err();
    assert!(
        resumed_duplicate.contains("already answered"),
        "{resumed_duplicate}"
    );
    assert_eq!(counts(&writer), after_resumed);

    let mut wrong_start = start;
    wrong_start.caused_by = Some("exp-not-the-recorded-request".into());
    let wrong = NativeReply {
        writer: writer.clone(),
        start: wrong_start,
        ids: ids("wrong-start"),
        at: 1_796_000_502.0,
        text: "Must not be posted either.".into(),
        written_by: "codex/session-native".into(),
        appended: None,
    }
    .commit()
    .unwrap_err();
    assert!(wrong.contains("exact native start"), "{wrong}");
    assert_eq!(
        counts(&writer),
        after_resumed,
        "a mismatched start wrote nothing"
    );

    drop(writer);
    task.join();
}

//! The front's reading of a run's events (`mars::runs`) against Python's own: `core.run_feed.RunFeed`
//! for `activity`, and `service._event_words` for `last_event.what`, over generated sequences of
//! the session updates MARS sends. The oracle is `MENTIS_PARITY_PYTHON` (else the R1 fixtures'
//! venv), with this clone's `mentis` importable.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use mentis_server::mars::runs::Runs;
use serde_json::{Value, json};

fn python() -> PathBuf {
    if let Some(named) = std::env::var_os("MENTIS_PARITY_PYTHON") {
        return PathBuf::from(named);
    }
    let venv = PathBuf::from(
        std::env::var("MENTIS_R1_FIXTURES").expect("MENTIS_PARITY_PYTHON or MENTIS_R1_FIXTURES"),
    )
    .join("venv");
    if cfg!(windows) {
        venv.join("Scripts").join("python.exe")
    } else {
        venv.join("bin").join("python")
    }
}

/// Each sequence's updates through `RunFeed` and `_event_words`, as `MarsExecution` hands them on:
/// a tool call's data in `model_dump`'s snake case, a message chunk's text as `data["text"]`.
const ORACLE: &str = r#"
import json, sys
from mentis.core.run_feed import RunFeed
from mentis.core.service import _event_words
from mentis.execution import RunEvent
out = []
for sequence in json.load(sys.stdin):
    feed, said = RunFeed(), []
    for at, u in enumerate(sequence, 1):
        kind = u["sessionUpdate"]
        data = {k: v for k, v in u.items() if k not in ("sessionUpdate", "_meta")}
        if "toolCallId" in data:
            data["tool_call_id"] = data.pop("toolCallId")
        if kind == "agent_message_chunk":
            data["text"] = (u.get("content") or {}).get("text", "")
        feed.add(kind, data, float(at))
        said.append([feed.activity, _event_words(RunEvent(kind, data, float(at)))])
    out.append(said)
print(json.dumps(out))
"#;

/// A small deterministic generator: the same sequences on every run.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self, below: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % below
    }
}

fn sequence(seed: u64, length: usize) -> Vec<Value> {
    let mut lcg = Lcg(seed);
    let titles = [
        "Read AGENTS.md",
        "Run  npm test",
        "Edit src/lib.rs",
        "",
        "Search the record",
        &"long ".repeat(40),
    ];
    let statuses = [None, Some("pending"), Some("in_progress"), Some("completed"), Some("failed")];
    (0..length)
        .map(|_| match lcg.next(7) {
            0 | 1 => json!({"sessionUpdate": "agent_message_chunk",
                            "content": {"type": "text", "text": "words"}}),
            2 => json!({"sessionUpdate": "agent_thought_chunk",
                        "content": {"type": "text", "text": "hm"}}),
            3 => {
                let mut update = json!({"sessionUpdate": "tool_call",
                                        "toolCallId": format!("t{}", lcg.next(4)),
                                        "title": titles[lcg.next(titles.len() as u64) as usize],
                                        "kind": "execute"});
                if let Some(status) = statuses[lcg.next(statuses.len() as u64) as usize] {
                    update["status"] = json!(status);
                }
                update
            }
            4 => {
                let mut update = json!({"sessionUpdate": "tool_call_update",
                                        "toolCallId": format!("t{}", lcg.next(4))});
                if let Some(status) = statuses[lcg.next(statuses.len() as u64) as usize] {
                    update["status"] = json!(status);
                }
                if lcg.next(3) == 0 {
                    update["title"] = json!(titles[lcg.next(titles.len() as u64) as usize]);
                }
                update
            }
            5 => {
                let step = |n: u64| match n {
                    0 => "pending",
                    1 => "in_progress",
                    _ => "completed",
                };
                json!({"sessionUpdate": "plan", "entries": [
                    {"content": "first step", "status": step(lcg.next(3)), "priority": "high"},
                    {"content": "second  step", "status": step(lcg.next(3)), "priority": "low"},
                ]})
            }
            _ => json!({"sessionUpdate": "usage_update", "used": 3, "size": 100}),
        })
        .collect()
}

#[test]
fn activity_and_event_words_read_as_python_s_over_generated_runs() {
    let sequences: Vec<Vec<Value>> = (1..=40).map(|seed| sequence(seed, 60)).collect();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
    let mut oracle = Command::new(python())
        .arg("-c")
        .arg(ORACLE)
        .current_dir(&root)
        .env("PYTHONPATH", &root)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the oracle starts");
    oracle
        .stdin
        .take()
        .unwrap()
        .write_all(serde_json::to_string(&sequences).unwrap().as_bytes())
        .unwrap();
    let done = oracle.wait_with_output().unwrap();
    assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
    let python: Vec<Vec<(Option<String>, String)>> = serde_json::from_slice(&done.stdout).unwrap();

    for (n, (updates, expected)) in sequences.iter().zip(&python).enumerate() {
        let runs = Runs::new();
        runs.dispatch(
            1,
            &json!({"runs": [{"run": "opr-1", "instance": "i", "opened_at": 0.0,
                              "performing_since": 0.0, "ended_at": null, "stop": null,
                              "outcome": null}]})
            .to_string(),
        )
        .unwrap();
        runs.session_asked("i");
        runs.session_opened("i", "s");
        for (at, (update, (activity, what))) in updates.iter().zip(expected).enumerate() {
            runs.update("s", update);
            let (_, observed) = runs.observed();
            let row = observed.get("opr-1").unwrap();
            let event: Value = serde_json::from_str(row.last_event.text()).unwrap();
            assert_eq!(
                (&row.activity, event["what"].as_str().unwrap()),
                (activity, what.as_str()),
                "sequence {n}, event {at}: {update}"
            );
        }
    }
}

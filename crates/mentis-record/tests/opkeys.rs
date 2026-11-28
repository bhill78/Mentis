//! Op keys decided inside the writer's transaction (`write::opkeys`) against Python's
//! `mentis.opkeys.keyed`: one script of keyed calls on two copies of one new Brain, the same answers,
//! and every `operational` row the same, chain hashes included. Then the concurrency the incident
//! was about: many sends of one key at once, with no lock, record it once.

mod support;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use mentis_record::pyjson::{self, Py};
use mentis_record::write::opkeys::{self, Call, Keyed};
use mentis_record::write::{ActRecord, Writer, WriterConfig};
use rusqlite::Connection;
use serde_json::{Value, json};
use support::{python, repo_root, run_python, scratch_dir};

fn new_brain(name: &str) -> PathBuf {
    let root = scratch_dir(name).join("brain");
    run_python(
        "import sys\nfrom mentis.api import create_corpus\nc = create_corpus(sys.argv[1])\n\
         getattr(c, 'close', lambda: None)()",
        &[root.to_str().unwrap()],
    );
    root
}

fn copy_brain(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        if e.file_type().unwrap().is_file() {
            std::fs::copy(e.path(), to.join(e.file_name())).unwrap();
        }
    }
}

fn py(v: &Value) -> Py {
    pyjson::loads(&v.to_string()).unwrap()
}

/// The script: each call, the ids and times its writes take, and what its operation answers.
fn steps() -> Value {
    let answer = json!({"turn": "ent-aaaaaaaaaaa1", "conversation": "ent-cccccccccc01",
                        "dispatch": {"participant": "@B"}, "dispatches": [], "n": 1,
                        "text": "caf\u{e9} \u{2014}", "f": 0.1});
    let many = json!({"a": "ent-000000000001", "b": "ent-000000000002", "c": "ent-000000000003",
                      "d": "ent-000000000004", "e": "ent-000000000005", "f": "ent-000000000006",
                      "g": "ent-000000000007", "h": "ent-000000000008", "i": "ent-000000000009",
                      "j": "opr-00000000000a", "k": 3});
    let step = |participant: &str, op: &str, args: Value, n: usize, answer: &Value| {
        json!({"participant": participant, "op": op, "args": args, "answer": answer,
               "execution": "inst-1:abcdef0123456789", "runtime": "claude",
               "ids": (0..n).map(|i| format!("opr-{:012x}", rand_id(participant, op, &args, i))).collect::<Vec<_>>(),
               "times": (0..n).map(|i| 1_795_000_000.25 + i as f64).collect::<Vec<_>>()})
    };
    json!([
        step(
            "@A",
            "respond",
            json!({"text": "hi", "op_key": "k1"}),
            2,
            &answer
        ),
        // the same key, the same call: the first answer, nothing written
        step(
            "@A",
            "respond",
            json!({"op_key": "k1", "text": "hi"}),
            2,
            &answer
        ),
        // the same key, another call: refused, nothing written
        step(
            "@A",
            "respond",
            json!({"text": "other", "op_key": "k1"}),
            2,
            &answer
        ),
        // the same key under another participant is another key
        step(
            "@B",
            "respond",
            json!({"text": "hi", "op_key": "k1"}),
            2,
            &answer
        ),
        // no key: just the operation
        step("@A", "respond", json!({"text": "unkeyed"}), 1, &answer),
        step(
            "@A",
            "respond",
            json!({"text": "blank key", "op_key": ""}),
            1,
            &answer
        ),
        // a key is stripped
        step(
            "@A",
            "claim_resource",
            json!({"kind": "port", "op_key": "  k2  "}),
            2,
            &many
        ),
        step(
            "@A",
            "claim_resource",
            json!({"kind": "port", "op_key": "k2"}),
            2,
            &many
        ),
        // malformed keys
        step(
            "@A",
            "respond",
            json!({"text": "x", "op_key": "   "}),
            1,
            &answer
        ),
        step(
            "@A",
            "respond",
            json!({"text": "x", "op_key": "x".repeat(161)}),
            1,
            &answer
        ),
        step(
            "@A",
            "respond",
            json!({"text": "x", "op_key": 7}),
            1,
            &answer
        ),
        // the bearer secret is never kept
        step(
            "@A",
            "arm_detached",
            json!({"op_key": "k3"}),
            2,
            &json!({"armed": "opr-0000000000aa", "report_token": "secret"})
        ),
        step(
            "@A",
            "arm_detached",
            json!({"op_key": "k3"}),
            2,
            &json!({"armed": "opr-0000000000aa", "report_token": "secret"})
        ),
    ])
}

fn rand_id(participant: &str, op: &str, args: &Value, i: usize) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (participant, op, args.to_string(), i).hash(&mut h);
    h.finish() & 0xffff_ffff_ffff
}

fn rows(root: &Path) -> Vec<Vec<String>> {
    let db = Connection::open(root.join("corpus.db")).unwrap();
    let mut st = db
        .prepare(
            "SELECT seq, id, at, actor, act, conversation, turn, execution, runtime, because, \
                  caused_by, about, detail, prev_hash, hash FROM operational ORDER BY seq",
        )
        .unwrap();
    st.query_map([], |r| {
        (0..15)
            .map(|i| {
                Ok(match r.get_ref(i)? {
                    rusqlite::types::ValueRef::Null => "NULL".into(),
                    rusqlite::types::ValueRef::Integer(n) => n.to_string(),
                    rusqlite::types::ValueRef::Real(f) => format!("{f:?}"),
                    rusqlite::types::ValueRef::Text(t) => String::from_utf8_lossy(t).into_owned(),
                    rusqlite::types::ValueRef::Blob(_) => "<blob>".into(),
                })
            })
            .collect()
    })
    .unwrap()
    .map(Result::unwrap)
    .collect()
}

fn answered(k: Keyed) -> Value {
    match k {
        Keyed::Ran(v) | Keyed::Replayed(v) => serde_json::from_str(&v.dumps()).unwrap(),
        Keyed::Refused(r) => json!({"refused": {"op": r.op, "why": r.why, "recovery": r.recovery}}),
        Keyed::OpRefused(body) => serde_json::from_str(&body.dumps()).unwrap(),
    }
}

#[test]
fn a_key_is_recorded_once_as_python_records_it() {
    let base = new_brain("opkeys");
    let (a, b) = (base.with_file_name("python"), base.with_file_name("rust"));
    copy_brain(&base, &a);
    copy_brain(&base, &b);
    let steps = steps();
    let file = base.with_file_name("steps.json");
    std::fs::write(&file, steps.to_string()).unwrap();

    let script = repo_root().join("crates/mentis-record/tests/support/opkeys_side.py");
    let done = python(&repo_root())
        .arg(script)
        .arg(&a)
        .arg(&file)
        .output()
        .unwrap();
    assert!(
        done.status.success(),
        "Python: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    let python_says: Vec<Value> = serde_json::from_slice(&done.stdout).unwrap();

    let (writer, task) = Writer::open(&b, WriterConfig::default()).unwrap();
    let mut rust_says = Vec::new();
    for step in steps.as_array().unwrap() {
        let s = step.clone();
        let got = writer
            .run(move |tx| {
                let ids: Vec<String> = s["ids"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|i| i.as_str().unwrap().to_owned())
                    .collect();
                let times: Vec<f64> = s["times"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|t| t.as_f64().unwrap())
                    .collect();
                let args = py(&s["args"]);
                let participant = s["participant"].as_str().unwrap().to_owned();
                let execution = s["execution"].as_str().unwrap().to_owned();
                let call = Call {
                    owner: &participant,
                    op: s["op"].as_str().unwrap(),
                    args: &args,
                    execution: Some(&execution),
                    runtime: Some("claude"),
                    at: times.get(1).copied().unwrap_or_default(),
                    extra: None,
                };
                let answer = py(&s["answer"]);
                let key_id = ids.get(1).cloned().unwrap_or_default();
                opkeys::keyed(tx, &call, &mut || key_id.clone(), |tx, plain| {
                    tx.append_act(&ActRecord {
                        id: ids[0].clone(),
                        at: times[0],
                        actor: participant.clone(),
                        act: "opkeys-test-wrote".into(),
                        execution: Some(execution.clone()),
                        runtime: Some("claude".into()),
                        detail: Some(pyjson::dict([("call", plain.clone())])),
                        ..ActRecord::default()
                    })?;
                    Ok(Ok(answer))
                })
            })
            .unwrap();
        rust_says.push(answered(got));
    }
    drop(writer);
    task.join();

    for (i, (p, r)) in python_says.iter().zip(&rust_says).enumerate() {
        assert_eq!(p, r, "step {i}: {}", steps[i]);
    }
    assert_eq!(python_says.len(), rust_says.len());
    let (pr, rr) = (rows(&a), rows(&b));
    assert_eq!(pr.len(), rr.len(), "the same number of acts");
    for (p, r) in pr.iter().zip(&rr) {
        assert_eq!(p, r, "one act, column for column");
    }
    let keyed = pr.iter().filter(|r| r[4] == "operation-keyed").count();
    assert_eq!(keyed, 4, "k1 for @A and @B, k2, k3: each once");
}

#[test]
fn many_sends_of_one_key_at_once_record_it_once_without_a_lock() {
    let root = new_brain("opkeys-race");
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let writer = Arc::new(writer);
    let threads: Vec<_> = (0..16)
        .map(|n| {
            let writer = Arc::clone(&writer);
            std::thread::spawn(move || {
                writer
                    .run(move |tx| {
                        let args = py(&json!({"text": "once", "op_key": "race"}));
                        let call = Call {
                            owner: "@A",
                            op: "respond",
                            args: &args,
                            execution: Some("inst-1"),
                            runtime: None,
                            at: 1_795_000_000.0,
                            extra: None,
                        };
                        let key_id = format!("opr-{:012x}", 0x1000 + n);
                        opkeys::keyed(tx, &call, &mut || key_id.clone(), |tx, _| {
                            tx.append_act(&ActRecord {
                                id: format!("opr-{:012x}", 0x2000 + n),
                                at: 1_795_000_000.0,
                                actor: "@A".into(),
                                act: "opkeys-test-wrote".into(),
                                ..ActRecord::default()
                            })?;
                            Ok(Ok(pyjson::dict([("turn", Py::str("ent-000000000001"))])))
                        })
                    })
                    .unwrap()
            })
        })
        .collect();
    let got: Vec<Keyed> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    let ran = got.iter().filter(|k| matches!(k, Keyed::Ran(_))).count();
    let replayed = got
        .iter()
        .filter(|k| matches!(k, Keyed::Replayed(_)))
        .count();
    assert_eq!((ran, replayed), (1, 15));
    drop(writer);
    task.join();
    let all = rows(&root);
    assert_eq!(
        all.iter().filter(|r| r[4] == "opkeys-test-wrote").count(),
        1
    );
    assert_eq!(all.iter().filter(|r| r[4] == "operation-keyed").count(), 1);
}

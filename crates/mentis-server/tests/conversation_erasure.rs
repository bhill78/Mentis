//! Permanent deletion of a Conversation (`mentis_ops::erasure`, the native delete and cleanup)
//! against Python's `conversation.erasure` and its Fluid doors: one seeded Brain (Python's own
//! erasure test world), the same status and the same bytes for every read, and the same rows after
//! every write.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use mentis_ops::erasure;
use mentis_record::write::{Writer, WriterConfig};
use mentis_record::{Brain, BrainOpener, ReadClass, RecordReader};
use mentis_server::conversation_erasure::{self as native, Clock, Here, Outcome};
use serde_json::{Value, json};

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
    c
}

fn ran(mut command: Command) -> String {
    let done = command.output().unwrap();
    assert!(
        done.status.success(),
        "Python: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    String::from_utf8(done.stdout).unwrap()
}

fn side(args: &[&str]) -> String {
    let mut c = python();
    c.arg(repo_root().join("crates/mentis-server/tests/support/erasure_side.py"))
        .args(args);
    ran(c)
}

fn seeded(name: &str) -> (PathBuf, Value) {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "conversation-erasure-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let root = dir.join("base");
    let mut made = python();
    made.arg("-c")
        .arg("import sys\nfrom mentis.api import create_corpus\ncreate_corpus(sys.argv[1]).close()")
        .arg(&root);
    ran(made);
    let ids = serde_json::from_str(&side(&["seed", root.to_str().unwrap()])).unwrap();
    (root, ids)
}

/// Python's answer to `GET /fluid/api/<path>`: (status, body bytes).
fn python_read(root: &Path, path: &str) -> (u16, String) {
    let got: Value = serde_json::from_str(&side(&["read", root.to_str().unwrap(), path])).unwrap();
    (
        got["status"].as_u64().unwrap() as u16,
        got["body"].as_str().unwrap().to_owned(),
    )
}

/// The native answer to the same read, as the handlers give it.
fn rust_read(root: &Path, path: &str) -> (u16, String) {
    let record = Brain::open(root).unwrap();
    let mut scope = record.read_scope(ReadClass::Foreground).unwrap();
    let scope = scope.as_mut();
    if path == "conversation-deletion" {
        return (200, erasure::permanent_deletion().dumps());
    }
    let rest = path.strip_prefix("conversations/").unwrap();
    let (cid, what) = rest.split_once('/').unwrap();
    match what {
        "deletion-impact" => match erasure::impact(scope, root, cid).unwrap() {
            Ok(body) => (200, body.dumps()),
            Err(refused) => {
                let (status, body) = erasure::refused_answer(refused);
                (status, body.dumps())
            }
        },
        "tombstone" => match erasure::tombstone(scope, cid).unwrap() {
            Some(body) => (200, body.dumps()),
            None => (
                404,
                format!(
                    "{{\"error\": \"no such Fluid surface\", \"path\": \"/fluid/api/{path}\"}}"
                ),
            ),
        },
        other => panic!("not a read here: {other}"),
    }
}

fn s<'a>(ids: &'a Value, key: &str) -> &'a str {
    ids[key].as_str().unwrap()
}

fn same_reads(root: &Path, paths: &[String]) {
    for path in paths {
        let (ps, pb) = python_read(root, path);
        let (rs, rb) = rust_read(root, path);
        assert_eq!((rs, &rb), (ps, &pb), "GET /fluid/api/{path}");
    }
}

fn read_paths(ids: &Value) -> Vec<String> {
    let mut out = vec!["conversation-deletion".to_owned()];
    for key in [
        "c", "active", "gone", "empty", "p1", "lesson", "worked", "busy",
    ] {
        for what in ["deletion-impact", "tombstone"] {
            out.push(format!("conversations/{}/{what}", s(ids, key)));
        }
    }
    out.push("conversations/ent-000000000000/deletion-impact".to_owned());
    out
}

#[test]
fn every_read_answers_as_python_does() {
    let (root, ids) = seeded("reads");
    let paths = read_paths(&ids);
    same_reads(&root, &paths);
    // the impact is what the deletion presents: a token, an erase set of the seeded content
    let (_, impact) = rust_read(
        &root,
        &format!("conversations/{}/deletion-impact", s(&ids, "c")),
    );
    let impact: Value = serde_json::from_str(&impact).unwrap();
    assert_eq!(impact["token"].as_str().unwrap().len(), 64, "{impact}");
    assert!(
        impact["counts"]["entries"].as_u64().unwrap() > 5,
        "{impact}"
    );
    assert!(
        !impact["surviving_records"].as_array().unwrap().is_empty(),
        "{impact}"
    );
}

#[test]
fn an_index_built_under_other_rules_is_refused_as_python_refuses_it() {
    let (root, ids) = seeded("stale-index");
    let mut tamper = python();
    tamper
        .arg("-c")
        .arg(
            "import sqlite3, sys\nc = sqlite3.connect(sys.argv[1])\n\
             c.execute(\"UPDATE ref_index SET target = '1' WHERE src = '~rules' AND kind = '~rules'\")\n\
             c.commit()",
        )
        .arg(root.join(mentis_record::CORPUS_DB));
    ran(tamper);
    let path = format!("conversations/{}/deletion-impact", s(&ids, "c"));
    let (status, body) = rust_read(&root, &path);
    assert_eq!(status, 422, "{body}");
    assert!(body.contains("reference-index-stale"), "{body}");
    same_reads(&root, &[path]);
}

fn rows(root: &Path) -> BTreeMap<String, Vec<String>> {
    let mut c = python();
    c.arg("-c")
        .arg(
            "import sqlite3, sys, json\nc = sqlite3.connect(sys.argv[1])\nout = {}\n\
             def enc(x): return {'$bytes': x.hex()} if isinstance(x, bytes) else str(x)\n\
             for (t,) in c.execute(\"SELECT name FROM sqlite_master WHERE type='table'\"):\n\
             \x20   out[t] = sorted(json.dumps(list(r), default=enc) for r in c.execute(f'SELECT * FROM \"{t}\"'))\n\
             print(json.dumps(out))",
        )
        .arg(root.join(mentis_record::CORPUS_DB));
    serde_json::from_str(&ran(c)).unwrap()
}

const T0: f64 = 1_900_000_500.25;

/// Copies a directory tree.
fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let t = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy(&e.path(), &t);
        } else {
            std::fs::copy(e.path(), t).unwrap();
        }
    }
}

fn sibling(root: &Path, suffix: &str) -> PathBuf {
    let mut text = root.as_os_str().to_owned();
    text.push(suffix);
    PathBuf::from(text)
}

/// The seeded Brain and its ledger siblings, at `work` (replacing what was there).
fn fresh(base: &Path, work: &Path) {
    let _ = std::fs::remove_dir_all(work);
    let _ = std::fs::remove_dir_all(sibling(work, ".erasures"));
    let _ = std::fs::remove_file(sibling(work, ".erasures.jsonl"));
    copy(base, work);
    copy(&sibling(base, ".erasures"), &sibling(work, ".erasures"));
    std::fs::copy(
        sibling(base, ".erasures.jsonl"),
        sibling(work, ".erasures.jsonl"),
    )
    .unwrap();
}

/// Everything a deletion leaves: every row of every table, the ledger, each erase set, and the
/// held bytes on disk.
fn left(root: &Path) -> Value {
    let mut sets = BTreeMap::new();
    for e in std::fs::read_dir(sibling(root, ".erasures")).unwrap() {
        let e = e.unwrap();
        sets.insert(
            e.file_name().to_string_lossy().into_owned(),
            std::fs::read_to_string(e.path()).unwrap(),
        );
    }
    let mut held = Vec::new();
    let store = root.join("artifacts").join("sha256");
    if let Ok(dirs) = std::fs::read_dir(&store) {
        for d in dirs {
            for f in std::fs::read_dir(d.unwrap().path()).unwrap() {
                held.push(f.unwrap().file_name().to_string_lossy().into_owned());
            }
        }
    }
    held.sort();
    json!({
        "rows": rows(root),
        "ledger": std::fs::read_to_string(sibling(root, ".erasures.jsonl")).unwrap(),
        "erase_sets": sets,
        "held": held,
    })
}

/// A step's answer as compared: timings zeroed and the door's cursor left out.
fn compared(mut body: Value) -> Value {
    if let Some(o) = body.as_object_mut() {
        o.remove("cursor");
        for k in ["writer_held_ms", "total_ms"] {
            if o.contains_key(k) {
                o.insert(k.into(), json!(0));
            }
        }
    }
    body
}

struct Step {
    verb: &'static str,
    cid: String,
    body: Value,
}

fn steps(ids: &Value) -> Vec<Step> {
    let owner = s(ids, "owner");
    let vera = s(ids, "vera");
    let step = |verb, key: &str, body: Value| Step {
        verb,
        cid: s(ids, key).to_owned(),
        body,
    };
    vec![
        step("cleanup", "c", json!({"author": owner})),
        step("cleanup", "gone", json!({"author": vera})),
        step("cleanup", "gone", json!({"author": "  "})),
        step("delete", "c", json!({})),
        step("delete", "c", json!({"author": owner})),
        step(
            "delete",
            "c",
            json!({"author": "ent-000000000000", "token": "x"}),
        ),
        step("delete", "active", json!({"author": owner, "token": "x"})),
        step("delete", "c", json!({"author": vera, "token": "@impact"})),
        step(
            "delete",
            "c",
            json!({"author": owner, "token": "not the impact"}),
        ),
        step("delete", "c", json!({"author": owner, "token": "@impact"})),
        step("delete", "c", json!({"author": owner, "token": "@same"})),
        step("delete", "c", json!({"author": owner, "token": "another"})),
        step("cleanup", "c", json!({"author": owner})),
        step(
            "delete",
            "empty",
            json!({"author": owner, "token": "@impact"}),
        ),
        step("cleanup", "gone", json!({"author": owner})),
        // Trash's work check walks the work recorded there (`Conversations._flight`)
        step(
            "delete",
            "busy",
            json!({"author": owner, "token": "@impact"}),
        ),
        step(
            "delete",
            "worked",
            json!({"author": owner, "token": "@impact"}),
        ),
        step(
            "delete",
            "worked",
            json!({"author": owner, "token": "@same"}),
        ),
        step("cleanup", "worked", json!({"author": owner})),
    ]
}

/// The token a step presents: the impact read now (Python's, which the native read must equal),
/// or the one the last read gave.
fn token_of(body: &mut Value, root: &Path, cid: &str, last: &mut String) {
    let wanted = body.get("token").and_then(Value::as_str).map(str::to_owned);
    match wanted.as_deref() {
        Some("@impact") => {
            let path = format!("conversations/{cid}/deletion-impact");
            let (_, got) = python_read(root, &path);
            let got: Value = serde_json::from_str(&got).unwrap();
            let (_, mine) = rust_read(root, &path);
            let mine: Value = serde_json::from_str(&mine).unwrap();
            assert_eq!(mine["token"], got["token"], "the impact token of {cid}");
            *last = got["token"].as_str().unwrap().to_owned();
            body["token"] = json!(last.clone());
        }
        Some("@same") => body["token"] = json!(last.clone()),
        _ => {}
    }
}

fn pinned(first: u64, at: f64) -> Clock {
    let mut n = first;
    Clock::new(
        move || at,
        move |prefix: &str| {
            let id = format!("{prefix}-{n:012x}");
            n += 1;
            id
        },
    )
}

#[test]
fn deletion_and_cleanup_write_what_python_writes() {
    let (base, ids) = seeded("writes");
    let work = base.parent().unwrap().join("work");
    let all = steps(&ids);
    // PYTHON, on a fresh copy
    fresh(&base, &work);
    let mut last = String::new();
    let mut bodies = Vec::new();
    let mut python = Vec::new();
    for (i, st) in all.iter().enumerate() {
        let mut body = st.body.clone();
        token_of(&mut body, &work, &st.cid, &mut last);
        let first = format!("{:x}", 0xe7a5_0000_0000_u64 + (i as u64) * 0x100);
        let at = T0 + i as f64 * 1.25;
        let got: Value = serde_json::from_str(&side(&[
            "command",
            work.to_str().unwrap(),
            st.verb,
            &st.cid,
            &body.to_string(),
            &first,
            &at.to_string(),
        ]))
        .unwrap();
        let answer: Value = serde_json::from_str(got["body"].as_str().unwrap()).unwrap();
        python.push((got["status"].as_u64().unwrap() as u16, compared(answer)));
        bodies.push(body);
    }
    let python_left = left(&work);
    // NATIVE, on a fresh copy at the same path
    fresh(&base, &work);
    let (writer, task) = Writer::open(&work, WriterConfig::default()).unwrap();
    for (i, st) in all.iter().enumerate() {
        let mut clock = pinned(
            0xe7a5_0000_0000_u64 + (i as u64) * 0x100,
            T0 + i as f64 * 1.25,
        );
        let body = &bodies[i];
        let outcome = if st.verb == "cleanup" {
            native::cleanup_command(&writer, &work, &st.cid, body, &mut clock).unwrap()
        } else {
            let (outcome, committed) =
                native::delete_command(&writer, &work, &st.cid, body, &Here::default(), &mut clock)
                    .unwrap();
            if committed {
                let by = body["author"].as_str().unwrap();
                native::after(&writer, &work, &st.cid, by, &mut clock);
            }
            outcome
        };
        let Outcome::Answer(status, answer) = outcome else {
            panic!("step {i} was not answered natively: {outcome:?}");
        };
        let answer: Value = serde_json::from_str(&answer.dumps()).unwrap();
        assert_eq!(
            (status, compared(answer)),
            python[i].clone(),
            "step {i}: {} {} {}",
            st.verb,
            st.cid,
            bodies[i]
        );
    }
    drop(writer);
    task.join();
    let native_left = left(&work);
    for key in ["erase_sets", "held"] {
        assert_eq!(native_left[key], python_left[key], "{key}");
    }
    // The ledger, line for line. Python's `at_iso` is `time.gmtime()` of the real clock, which
    // the pinned `time.time` does not reach; the native one is its line's own `at`.
    let lines = |v: &Value| -> Vec<Value> {
        v.as_str()
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    };
    let (pl, nl) = (lines(&python_left["ledger"]), lines(&native_left["ledger"]));
    assert_eq!(pl.len(), nl.len(), "ledger lines");
    for (p, n) in pl.iter().zip(&nl) {
        let (mut p, mut n) = (p.clone(), n.clone());
        if p["at"].as_f64().unwrap() >= T0 {
            assert_eq!(
                n["at_iso"],
                json!(native::iso_utc(n["at"].as_f64().unwrap())),
                "{n}"
            );
            p["at_iso"] = json!(null);
            n["at_iso"] = json!(null);
        }
        assert_eq!(n, p, "a ledger line");
    }
    let (p, r) = (&python_left["rows"], &native_left["rows"]);
    for (table, prow) in p.as_object().unwrap() {
        assert_eq!(&r[table], prow, "every {table} row");
    }
    // erased content is in no row, and the file only it held is gone
    let text = serde_json::to_string(&native_left["rows"]).unwrap();
    for seed in [
        "SEEDPOST-a1Bx4",
        "SEEDREPLY-c9Dy5",
        "SEEDEDITED-e2Fz6",
        "SEEDTOPIC-g4Hv7",
        "SEEDMATERIAL-o1Pq2",
        "SEEDDETAIL-s3Rt4",
        "SEEDFILENAME-i6Ju8",
    ] {
        assert!(!text.contains(seed), "{seed} is still in the record");
    }
    assert!(
        !native_left["held"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d == s(&ids, "dig_x"))
    );
}

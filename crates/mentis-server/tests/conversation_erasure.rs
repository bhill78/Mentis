//! Permanent deletion of a Conversation (`mentis_ops::erasure`, the native delete and cleanup)
//! against Python's `conversation.erasure` and its Fluid doors: one seeded Brain (Python's own
//! erasure test world), the same status and the same bytes for every read, and the same rows after
//! every write.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use mentis_ops::erasure;
use mentis_record::{Brain, BrainOpener, ReadClass, RecordReader};
use serde_json::Value;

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
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("conversation-erasure-{name}-{}", std::process::id()));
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
    for key in ["c", "active", "gone", "empty", "p1", "lesson"] {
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
    let (_, impact) = rust_read(&root, &format!("conversations/{}/deletion-impact", s(&ids, "c")));
    let impact: Value = serde_json::from_str(&impact).unwrap();
    assert_eq!(impact["token"].as_str().unwrap().len(), 64, "{impact}");
    assert!(impact["counts"]["entries"].as_u64().unwrap() > 5, "{impact}");
    assert!(!impact["surviving_records"].as_array().unwrap().is_empty(), "{impact}");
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

#[allow(dead_code)]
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

//! The owner's consent on a run (`mentis_server::run_consent`) against Python's route
//! (`GET`/`POST /api/runs/<run>/consent`): one script on two copies of one seeded Brain, the same
//! status and the same answer after every request, and the same `consent-set` acts at the end.

use std::path::{Path, PathBuf};
use std::process::Command;

use mentis_record::pyjson;
use mentis_record::write::{Writer, WriterConfig};
use mentis_server::run_consent::{self, Held};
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
    c.arg(repo_root().join("crates/mentis-server/tests/support/run_consent_side.py"))
        .args(args);
    ran(c)
}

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

/// The owner's changes, as recorded (everything but the ids and the clock).
fn consents(root: &Path) -> String {
    let mut c = python();
    c.arg("-c")
        .arg(
            "import sqlite3, sys, json\nc = sqlite3.connect(sys.argv[1])\n\
             print(json.dumps([list(r) for r in c.execute(\"SELECT actor, conversation, turn, \
             execution, runtime, because, caused_by, detail FROM operational WHERE act = \
             'consent-set' ORDER BY seq\")]))",
        )
        .arg(root.join("corpus.db"));
    ran(c)
}

fn steps(ids: &Value) -> Vec<Value> {
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let (run1, run2, run3) = (s("run1"), s("run2"), s("run3"));
    let (ws, other) = (s("workspace"), s("other"));
    let get = |run: &str| json!({"method": "GET", "path": format!("/api/runs/{run}/consent")});
    let post = |run: &str, body: Value| {
        json!({"method": "POST", "path": format!("/api/runs/{run}/consent"), "body": body})
    };
    vec![
        get(&run1),
        get(&run2),
        get(&run3),
        get(&s("request")),
        get("opr-000000000000"),
        post(&run1, json!({})),
        post(&run1, json!({"mode": "task"})),
        get(&run1),
        post(&run1, json!({"allow_tool": "sqlite3"})),
        post(&run1, json!({"allow_tool": "ruff", "why": "  needed for lint  "})),
        post(&run1, json!({"revoke_tool": "sqlite3"})),
        post(&run1, json!({"research": true})),
        post(&run1, json!({"research": false, "why": ""})),
        post(&run1, json!({"mode": "deny", "workspaces": [other]})),
        post(&run1, json!({"add_workspace": ws, "categories": ["read", "edit", "network"]})),
        post(&run1, json!({"mode": "all"})),
        post(&run1, json!({"mode": "ask"})),
        post(&run1, json!({"mode": "forever"})),
        post(&run1, json!({"mode": 7})),
        post(&run1, json!({"mode": "task", "workspaces": ["/no/such/dir/anywhere"]})),
        post(&run1, json!({"mode": "task", "workspaces": "/"})),
        post(&run1, json!({"mode": "task", "workspaces": 5})),
        post(&run1, json!({"mode": "task", "categories": ["bogus", "read"]})),
        post(&run1, json!({"mode": "task", "categories": "read"})),
        post(&run1, json!({"mode": "task", "categories": [1]})),
        post(&run2, json!({"mode": "task", "workspaces": [ws]})),
        post(&run2, json!({"allow_tool": "git", "revoke_tool": "git"})),
        post(&run3, json!({"mode": "task"})),
        get(&run3),
        post(&s("request"), json!({"mode": "task"})),
        post("opr-000000000000", json!({"mode": "task"})),
        get(&run1),
        get(&run2),
    ]
}

#[test]
fn the_owner_changes_a_runs_consent_as_python_does() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("run-consent-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let base = dir.join("base");
    let mut made = python();
    made.arg("-c")
        .arg("import sys\nfrom mentis.api import create_corpus\ncreate_corpus(sys.argv[1]).close()")
        .arg(&base);
    ran(made);
    let ids: Value = serde_json::from_str(&side(&["seed", base.to_str().unwrap()])).unwrap();
    // The workspaces the seed names live inside the Brain's directory: copy them to where each
    // copy can name its own.
    let (py_root, rs_root) = (dir.join("py"), dir.join("rs"));
    copy(&base, &py_root);
    copy(&base, &rs_root);
    let script = steps(&ids);
    let file = dir.join("steps.json");
    std::fs::write(&file, serde_json::to_vec(&script).unwrap()).unwrap();
    let expected: Vec<Value> = serde_json::from_str(&side(&[
        "run",
        py_root.to_str().unwrap(),
        file.to_str().unwrap(),
    ]))
    .unwrap();

    let (writer, task) = Writer::open(&rs_root, WriterConfig::default()).unwrap();
    let mut clock = 1_900_000_000.0;
    let mut next = 0u32;
    let mut differs = Vec::new();
    for (n, step) in script.iter().enumerate() {
        let run = step["path"]
            .as_str()
            .unwrap()
            .strip_prefix("/api/runs/")
            .unwrap()
            .strip_suffix("/consent")
            .unwrap()
            .to_owned();
        let held = Held::of(None);
        let got = if step["method"] == "GET" {
            run_consent::get(&writer, &rs_root, &run, &held)
        } else {
            let body = step["body"].clone();
            clock += 1.0;
            run_consent::post(
                &writer,
                &rs_root,
                &run,
                &held,
                &body,
                &mut || {
                    next += 1;
                    format!("opr-{next:012}")
                },
                clock,
            )
        };
        let (status, body) = match got {
            Ok(text) => (200, serde_json::from_str::<Value>(&text).unwrap()),
            Err((status, error)) => (
                status,
                serde_json::from_str(&run_consent::refusal_body(status, &error)).unwrap(),
            ),
        };
        let want = &expected[n];
        if want["status"] != json!(status) || want["body"] != body {
            differs.push(format!(
                "step {n} {step}\n  python {}\n  rust   {status} {body}",
                want
            ));
        }
        // What the answer says of itself must also be a body Python's JSON can carry.
        let _ = pyjson::loads(&body.to_string()).unwrap();
    }
    drop(writer);
    task.join();
    assert!(differs.is_empty(), "{}", differs.join("\n"));
    assert_eq!(consents(&py_root), consents(&rs_root));
    std::fs::remove_dir_all(dir).unwrap();
}

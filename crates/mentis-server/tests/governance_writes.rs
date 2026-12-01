//! The owner's governance writes (`mentis_server::governance_writes` on the M2 writer) against
//! Python's routes (`web._routes`): one script on two copies of one seeded Brain, the same status
//! and answer for every request, and every row of every table the same, chain hashes included.
//! Then: what Rust doesn't own, with nothing written.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use mentis_record::pyjson;
use mentis_record::write::{Writer, WriterConfig};
use mentis_server::governance_writes::{self, Decision};
use serde_json::{Value, json};

/// After everything the seed wrote at the real clock.
const T0: f64 = 1_900_000_100.5;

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
    c.arg(repo_root().join("crates/mentis-server/tests/support/governance_writes_side.py"))
        .args(args);
    ran(c)
}

fn seeded(name: &str) -> (PathBuf, Value) {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("governance-writes-{name}-{}", std::process::id()));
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

/// Every row of every table.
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
        .arg(root.join("corpus.db"));
    serde_json::from_str(&ran(c)).unwrap()
}

fn decide(writer: &Writer, root: &Path, step: &Value) -> Option<Decision> {
    let body = pyjson::loads(&step["body"].to_string()).unwrap();
    let asked = governance_writes::asked(step["path"].as_str().unwrap(), &body)?;
    let mut ids = step["ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i.as_str().unwrap().to_owned())
        .collect::<Vec<_>>()
        .into_iter();
    Some(
        governance_writes::run(
            writer,
            asked,
            root.to_path_buf(),
            step["at"].as_f64().unwrap(),
            Box::new(move |_| ids.next().expect("an id the step gave")),
        )
        .unwrap_or_else(|error| panic!("{error}: {step}")),
    )
}

fn answer(status: u16, body: &pyjson::Py) -> Value {
    json!({"status": status, "body": serde_json::from_str::<Value>(&body.dumps()).unwrap()})
}

fn rust_answer(writer: &Writer, root: &Path, step: &Value) -> Value {
    match decide(writer, root, step) {
        Some(Decision::Answered(body)) => answer(200, &body),
        Some(Decision::Refused(body)) => answer(400, &body),
        other => {
            // A write the record refuses: the door answers it as the post door does.
            panic!("a request the door owns was {other:?}: {step}")
        }
    }
}

fn numbered(requests: Vec<(String, Value)>) -> Vec<Value> {
    requests
        .into_iter()
        .enumerate()
        .map(|(n, (path, body))| {
            json!({"path": path, "body": body, "at": T0 + n as f64,
                   "ids": (0..4).map(|i| format!("opr-5te9{n:04}{i:04}")).collect::<Vec<_>>()})
        })
        .collect()
}

/// The act the step numbered `n` wrote.
fn made(n: usize) -> String {
    format!("opr-5te9{n:04}0000")
}

fn steps(ids: &Value) -> Vec<Value> {
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let new = "/api/suitability".to_owned();
    let on = |target: &str, action: &str| format!("/api/suitability/{target}/{action}");
    let good = |more: Value| {
        let mut body = json!({"pattern": "claude-*", "reasoning_max": "deep",
                              "basis": "the owner says", "evidence": [s("act"), s("entry")]});
        for (key, value) in more.as_object().unwrap() {
            body[key] = value.clone();
        }
        body
    };
    let arrive = "/api/governance/arrive".to_owned();
    numbered(vec![
        // 0: a statement of the owner's own
        (
            new.clone(),
            good(json!({"runtimes": ["claude"], "open": true, "ignored": 1})),
        ),
        (new.clone(), json!({})),
        (new.clone(), good(json!({"pattern": "  "}))),
        (new.clone(), good(json!({"pattern": 3}))),
        (new.clone(), good(json!({"reasoning_max": "huge"}))),
        (new.clone(), good(json!({"runtimes": ["claude", " "]}))),
        (new.clone(), good(json!({"runtimes": "claude"}))),
        (new.clone(), good(json!({"open": "yes"}))),
        (new.clone(), good(json!({"insufficient": null}))),
        (new.clone(), good(json!({"basis": " "}))),
        (new.clone(), good(json!({"evidence": [""]}))),
        (new.clone(), good(json!({"evidence": ["opr-000000000000"]}))),
        (new.clone(), good(json!({"supersedes": ""}))),
        (new.clone(), good(json!({"supersedes": "opr-000000000000"}))),
        // 14: ending a legacy statement by replacing it, once
        (
            new.clone(),
            good(json!({"supersedes": "legacy-tier:claude-fable-5", "insufficient": true})),
        ),
        (
            new.clone(),
            good(json!({"supersedes": "legacy-tier:claude-fable-5"})),
        ),
        // proposals: established exactly as proposed, once
        (on(&s("one"), "establish"), json!({"pattern": "not-this"})),
        (on(&s("one"), "establish"), json!({})),
        (on("opr-000000000000", "establish"), json!({})),
        (on(&s("replacing"), "establish"), json!({})),
        // proposes to replace what step 21 ends first
        (on(&s("two"), "decline"), json!({})),
        (
            on("legacy-tier:gpt-6-luna", "supersede"),
            json!({"why": "retired"}),
        ),
        (on(&s("stale"), "establish"), json!({})),
        (on(&s("two"), "decline"), json!({"why": "   "})),
        (on(&s("two"), "decline"), json!({"why": 4})),
        (
            on(&s("two"), "decline"),
            json!({"why": "", "because": "not shown"}),
        ),
        (on(&s("two"), "decline"), json!({"why": "again"})),
        (on(&s("two"), "supersede"), json!({"why": "not standing"})),
        // ending what stands, once
        (
            on(&made(0), "supersede"),
            json!({"why": "ended \u{2014} replaced"}),
        ),
        (on(&made(0), "supersede"), json!({"why": "twice"})),
        (on(&made(14), "decline"), json!({"why": "not a proposal"})),
        (on(&s("gone"), "decline"), json!({"because": "gone"})),
        // arrivals
        (arrive.clone(), json!({"participant": s("owner")})),
        (
            arrive.clone(),
            json!({"participant": s("agent"), "conversation": s("home")}),
        ),
        (arrive.clone(), json!({})),
        (arrive.clone(), json!({"participant": ""})),
        (
            arrive.clone(),
            json!({"participant": null, "conversation": s("home")}),
        ),
    ])
}

#[test]
fn the_owner_s_governance_writes_are_recorded_as_python_s_routes_record_them() {
    let (base, ids) = seeded("parity");
    let script = steps(&ids);
    let theirs = base.with_file_name("python");
    let ours = base.with_file_name("rust");
    copy(&base, &theirs);
    copy(&base, &ours);
    let steps_file = base.with_file_name("steps.json");
    std::fs::write(&steps_file, serde_json::to_vec(&script).unwrap()).unwrap();
    let said: Vec<Value> = serde_json::from_str(&side(&[
        "run",
        theirs.to_str().unwrap(),
        steps_file.to_str().unwrap(),
    ]))
    .unwrap();
    assert_eq!(said.len(), script.len());
    let (writer, task) = Writer::open(&ours, WriterConfig::default()).unwrap();
    for (step, python) in script.iter().zip(&said) {
        assert_eq!(&rust_answer(&writer, &ours, step), python, "{step}");
    }
    drop(writer);
    task.join();
    let accepted = said
        .iter()
        .filter(|answer| answer["body"]["ok"] == true)
        .count();
    assert!(accepted >= 7, "the script records decisions: {accepted}");
    let (python, rust) = (rows(&theirs), rows(&ours));
    assert_eq!(
        python.keys().collect::<Vec<_>>(),
        rust.keys().collect::<Vec<_>>()
    );
    for (table, theirs) in &python {
        for (theirs, ours) in theirs.iter().zip(&rust[table]) {
            assert_eq!(theirs, ours, "one {table} row, column for column");
        }
        assert_eq!(theirs.len(), rust[table].len(), "{table} rows");
    }
}

#[test]
fn what_python_reads_its_own_way_is_not_owned() {
    let none = pyjson::loads("[1]").unwrap();
    let empty = pyjson::loads("{}").unwrap();
    for path in [
        "/api/suitability/",
        "/api/suitability/x",
        "/api/suitability/x/other",
        "/api/suitability/x/establish/more",
        "/api/suitability/a%20b/establish",
        "/api/governance/other",
    ] {
        assert!(governance_writes::asked(path, &empty).is_none(), "{path}");
    }
    assert!(governance_writes::asked("/api/suitability", &none).is_none());
    assert!(governance_writes::asked("/api/governance/arrive", &none).is_none());
    let odd = pyjson::loads(r#"{"participant": 3}"#).unwrap();
    assert!(governance_writes::asked("/api/governance/arrive", &odd).is_none());
}

//! The owner keeping and correcting record summaries (`mentis_server::summary_writes`) against
//! Python's route (`web.ladder.routes`): one script on two copies of one seeded Brain, the same
//! answer and the same summaries file, byte for byte, after every request, and no row of the
//! record changed by any of them. Then: what Rust doesn't own.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use mentis_record::pyjson;
use mentis_record::write::{Writer, WriterConfig};
use mentis_server::summary_writes::{self, Decision};
use serde_json::{Value, json};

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
    c.arg(repo_root().join("crates/mentis-server/tests/support/summary_writes_side.py"))
        .args(args);
    ran(c)
}

fn seeded(name: &str) -> (PathBuf, Value) {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("summary-writes-{name}-{}", std::process::id()));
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
    let asked = summary_writes::asked(step["path"].as_str().unwrap(), &body)?;
    Some(
        summary_writes::run(
            writer,
            asked,
            root.to_path_buf(),
            step["at"].as_f64().unwrap(),
        )
        .unwrap(),
    )
}

fn steps(ids: &Value) -> Vec<Value> {
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let (owner, lesson) = (s("owner"), s("lesson"));
    let one = |id: &str, body: Value| (format!("/api/ladder/summaries/{id}"), body);
    let by = |summary: Value| json!({"attributed_to": owner, "summary": summary});
    let batch = |model: Value, items: Value| {
        (
            "/api/ladder/summaries".to_owned(),
            json!({"attributed_to": owner, "model": model, "items": items}),
        )
    };
    let long = "w ".repeat(120);
    let mut asked = vec![
        // Who may say it.
        one(&lesson, json!({"summary": "x"})),
        one(&lesson, json!({"attributed_to": "  ", "summary": "x"})),
        one(&lesson, json!({"attributed_to": 7, "summary": "x"})),
        one(
            &lesson,
            json!({"attributed_to": "ent-000000000000", "summary": "x"}),
        ),
        one(
            &lesson,
            json!({"attributed_to": s("agent"), "summary": "x"}),
        ),
        one("ent-000000000000", by(json!("x"))),
        // What a summary is.
        one(&lesson, json!({"attributed_to": owner})),
        one(&lesson, by(json!(5))),
        one(&lesson, by(json!(" \t\n "))),
        one(&lesson, by(json!(long))),
        // Forgetting what was never kept, then keeping, correcting and forgetting.
        one(&lesson, json!({"attributed_to": owner, "remove": true})),
        one(&s("post"), json!({"attributed_to": owner, "remove": true})),
        one(
            &lesson,
            by(json!(
                "  Strip \u{a0} dangling\u{1d}links first \u{2014} \"always\" \\ caf\u{e9}.  "
            )),
        ),
        one(&s("persona"), by(json!("Keeps the ladder."))),
        one(&s("unnamed"), by(json!("Nobody in particular."))),
        one(&s("post"), by(json!("A post."))),
    ];
    for round in 0..7 {
        asked.push(one(
            &lesson,
            by(json!(format!("Corrected, round {round}."))),
        ));
    }
    asked.extend([
        one(
            &lesson,
            json!({"attributed_to": owner, "remove": "yes", "summary": "Not removed."}),
        ),
        // A generated batch: a written one stands, and each is kept or refused by itself.
        batch(json!("  "), json!([{"id": lesson, "summary": "x"}])),
        batch(json!(null), json!([{"id": lesson, "summary": "x"}])),
        batch(json!("m"), json!([])),
        batch(json!("m"), json!("all")),
        batch(
            json!(format!("  model {}  ", "m".repeat(150))),
            json!([
                {"id": lesson, "summary": "Replaces a written one."},
                {"id": "ent-000000000000", "summary": "x"},
                {"id": 5, "summary": "x"},
                "not an object",
                {"summary": "no id"},
                {"id": s("persona"), "summary": ""},
            ]),
        ),
        one(&lesson, json!({"attributed_to": owner, "remove": true})),
        batch(
            json!("sketcher"),
            json!([
                {"id": lesson, "summary": "Generated once."},
                {"id": lesson, "summary": "Generated twice."},
            ]),
        ),
        one(&lesson, by(json!("Written over a generated one."))),
        one(
            &s("persona"),
            json!({"attributed_to": owner, "remove": true}),
        ),
        one(
            &s("unnamed"),
            json!({"attributed_to": owner, "remove": true}),
        ),
        one(&s("post"), json!({"attributed_to": owner, "remove": true})),
        one(&lesson, json!({"attributed_to": owner, "remove": true})),
    ]);
    let mut out: Vec<Value> = asked
        .into_iter()
        .enumerate()
        .map(|(n, (path, body))| json!({"path": path, "body": body, "at": T0 + n as f64}))
        .collect();
    // A file that isn't one is no summaries, and is replaced; so is one of another shape.
    for (n, file) in ["{not json", "[1, 2]", "{\"summaries\": []}"]
        .iter()
        .enumerate()
    {
        out.push(
            json!({"path": format!("/api/ladder/summaries/{lesson}"), "file": file,
            "body": {"attributed_to": owner, "summary": "After a bad file."},
            "at": T0 + 900.0 + n as f64}),
        );
    }
    out
}

#[test]
fn summaries_are_kept_as_python_s_route_keeps_them() {
    let (base, ids) = seeded("parity");
    let (a, b) = (base.with_file_name("python"), base.with_file_name("rust"));
    copy(&base, &a);
    copy(&base, &b);
    let steps = steps(&ids);
    let file = base.with_file_name("steps.json");
    std::fs::write(&file, Value::from(steps.clone()).to_string()).unwrap();
    let python_says: Vec<Value> =
        serde_json::from_str(&side(&["run", a.to_str().unwrap(), file.to_str().unwrap()])).unwrap();
    let before = rows(&b);
    let (writer, task) = Writer::open(&b, WriterConfig::default()).unwrap();
    let held = b.join("presentation").join("record-summaries.json");
    for (i, step) in steps.iter().enumerate() {
        if let Some(text) = step["file"].as_str() {
            std::fs::create_dir_all(held.parent().unwrap()).unwrap();
            std::fs::write(&held, text).unwrap();
        }
        let answer = match decide(&writer, &b, step) {
            Some(Decision::Answered(answer)) => {
                serde_json::from_str(&answer.dumps()).unwrap_or(Value::Null)
            }
            other => panic!("step {i} {step}: {other:?}"),
        };
        let kept = std::fs::read_to_string(&held).ok();
        assert_eq!(python_says[i]["answer"], answer, "step {i}: {step}");
        assert_eq!(
            python_says[i]["file"],
            kept.map_or(Value::Null, Value::from),
            "the file after step {i}: {step}"
        );
    }
    drop(writer);
    task.join();
    assert_eq!(rows(&b), before, "nothing was written to the record");
    let aside: Vec<_> = std::fs::read_dir(held.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name != "record-summaries.json")
        .collect();
    assert_eq!(
        aside.len(),
        1,
        "the unreadable file was set aside: {aside:?}"
    );
    assert!(
        python_says
            .iter()
            .any(|said| said["answer"]["summary"]["by_alias"] == "@brian"),
        "a kept summary names who wrote it"
    );
    assert!(
        python_says.iter().any(|said| said["answer"]["refused"]
            .as_array()
            .is_some_and(|r| r.len() == 6)),
        "a batch refused each for its own reason"
    );
}

#[test]
fn what_summary_writes_do_not_own_is_left() {
    let body = pyjson::loads("[1]").unwrap();
    assert!(summary_writes::asked("/api/ladder/summaries", &body).is_none());
    let body = pyjson::loads("{}").unwrap();
    for path in [
        "/api/ladder/summaries/",
        "/api/ladder/summaries/a%20b",
        "/api/ladder/summaries/ent-1/more",
        "/api/ladder/summariesx",
        "/api/suitability",
    ] {
        assert!(summary_writes::asked(path, &body).is_none(), "{path}");
    }
}
